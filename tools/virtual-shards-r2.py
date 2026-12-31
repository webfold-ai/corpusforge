"""Build a verified Icechunk virtual corpus view over already-published immutable R2 objects.

Use existing SHA-256 key convention under an explicit source prefix. The helper does
not grant S3 access, upload source bytes, or replace Corpusforge's canonical format.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import icechunk
import zarr
import numpy as np

spec=importlib.util.spec_from_file_location("virtual_shards",Path(__file__).with_name("virtual-shards.py"))
base=importlib.util.module_from_spec(spec);spec.loader.exec_module(base)

def build_remote(source,verifier,storage,prefix,container,credentials,requests_per_object=1):
    subprocess.run([str(verifier.resolve()),"verify",str(source.resolve())],check=True,stdout=subprocess.DEVNULL)
    manifest=(source/"manifest.json").read_bytes()
    m=json.loads(manifest)
    if m["format"]!="corpusforge-tokshard-v1" or len(m["shards"])*2>base.MAX_FILES:
        raise ValueError("unsupported corpus manifest")
    dtype={"u16":"<u2","u32":"<u4"}[m["dtype"]]
    config=icechunk.RepositoryConfig()
    # R2 charges per range request. A full-verified shard needs one GET,
    # not five subranges. Allow native deployments to opt into parallel reads.
    if not 1<=requests_per_object<=18:raise ValueError("invalid request concurrency")
    config.storage=icechunk.StorageSettings(concurrency=icechunk.StorageConcurrencySettings(max_concurrent_requests_for_object=requests_per_object))
    config.set_virtual_chunk_container(icechunk.VirtualChunkContainer(prefix,container))
    repo=icechunk.Repository.create(storage,config=config,authorize_virtual_chunk_access={prefix:credentials})
    session=repo.writable_session("main")
    g=zarr.group(store=session.store,zarr_format=3)
    g.attrs["source_manifest_sha256"]=base.sha(manifest)
    g.attrs["source_format"]=m["format"]
    total=0
    for shard in m["shards"]:
        for n,d,t in [(shard["file"],shard["sha256"],dtype),(shard["index_file"],shard["index_sha256"],"<u8")]:
            if not re.fullmatch(r"shard-[0-9]+\.(bin|idx)",n) or not re.fullmatch(r"[0-9a-f]{64}",d):raise ValueError("invalid shard identity")
            p=source/n; size=p.stat().st_size; width=np.dtype(t).itemsize
            if p.is_symlink() or not p.is_file() or not 0<size<=base.MAX_BYTES or size%width:raise ValueError("invalid source extent")
            a=g.create_array(n,shape=(size//width,),chunks=(size//width,),dtype=t,compressors=None)
            a.attrs["sha256"]=d
            session.store.set_virtual_ref(n+"/c/0",prefix+d,offset=0,length=size)
            # Verify remote bytes immediately; an unavailable/corrupt remote source
            # must not publish a snapshot. Reads later still need digest verification.
            base.verified_read(g,n,d)
            total+=size
    snapshot=session.commit("Verified content-addressed remote corpus")
    return dict(snapshot=snapshot,source_manifest_sha256=base.sha(manifest),referenced_bytes=total,source_payload_copied=0)

def r2_build(source,verifier,account,source_bucket,source_prefix,repo_bucket,repo_prefix,requests_per_object=1):
    if not re.fullmatch(r"[0-9a-f]{32}",account):raise ValueError("account ID")
    for bucket in (source_bucket,repo_bucket):
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]{1,62}",bucket):raise ValueError("bucket")
    for p in (source_prefix,repo_prefix):
        if not re.fullmatch(r"[a-zA-Z0-9_-]+(?:/[a-zA-Z0-9_-]+)*",p):raise ValueError("explicit nonempty key prefix")
    if source_bucket==repo_bucket and (source_prefix==repo_prefix or source_prefix.startswith(repo_prefix+"/") or repo_prefix.startswith(source_prefix+"/")):
        raise ValueError("source and repo storage prefixes must be separate")
    endpoint=f"https://{account}.r2.cloudflarestorage.com"
    prefix=f"s3://{source_bucket}/{source_prefix}/"
    storage=icechunk.r2_storage(bucket=repo_bucket,prefix=repo_prefix,account_id=account,from_env=True,force_path_style=True)
    container=icechunk.s3_store(region="auto",endpoint_url=endpoint,s3_compatible=True,force_path_style=True)
    return build_remote(source,verifier,storage,prefix,container,icechunk.Credentials.S3(icechunk.s3_credentials(from_env=True)),requests_per_object)

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("source",type=Path);p.add_argument("--verifier",type=Path,required=True)
    for a in ("account","source-bucket","source-prefix","repo-bucket","repo-prefix"):p.add_argument("--"+a,required=True)
    p.add_argument("--requests-per-object",type=int,default=1)
    a=p.parse_args()
    print(json.dumps(r2_build(a.source,a.verifier,a.account,a.source_bucket,a.source_prefix,a.repo_bucket,a.repo_prefix,a.requests_per_object)))
