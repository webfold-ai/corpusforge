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

def build_remote(source,verifier,storage,prefix,container,credentials,requests_per_object=1,expected_snapshot=None,revalidate=False):
    source=source.resolve(strict=True)
    path=source/"manifest.json"
    if path.is_symlink() or path.stat().st_size>16*1024*1024:raise ValueError("manifest bound")
    manifest=path.read_bytes()
    subprocess.run([str(verifier.resolve()),"verify",str(source)],check=True,stdout=subprocess.DEVNULL)
    if path.read_bytes()!=manifest:raise ValueError("source manifest changed during verification")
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
    # Explicit prior-snapshot authorization; never silently adopt an existing
    # repository or rebase a concurrent update. Existing pinned snapshots are
    # immutable metadata, not proof of current remote object availability.
    if expected_snapshot is None:
        repo=icechunk.Repository.create(storage,config=config,authorize_virtual_chunk_access={prefix:credentials})
        session=repo.writable_session("main")
        g=zarr.group(store=session.store,zarr_format=3)
    else:
        repo=icechunk.Repository.open(storage,config=config,authorize_virtual_chunk_access={prefix:credentials})
        session=repo.writable_session("main")
        if session.snapshot_id!=expected_snapshot:raise ValueError("expected snapshot conflict")
        g=zarr.open_group(store=session.store,mode="a",zarr_format=3)
        if g.attrs.get("source_prefix")!=prefix or g.attrs.get("source_format")!=m["format"]:
            raise ValueError("existing repository source binding mismatch")
    source_pin=base.sha(manifest)
    same=expected_snapshot is not None and g.attrs.get("source_manifest_sha256")==source_pin
    entries={}
    for shard in m["shards"]:
        for n,d,t in [(shard["file"],shard["sha256"],dtype),(shard["index_file"],shard["index_sha256"],"<u8")]:
            if n in entries or not re.fullmatch(r"shard-[0-9]+\.(bin|idx)",n) or not re.fullmatch(r"[0-9a-f]{64}",d):raise ValueError("invalid shard identity")
            p=source/n; size=p.stat().st_size; width=np.dtype(t).itemsize
            if p.is_symlink() or not p.is_file() or not 0<size<=base.MAX_BYTES or size%width:raise ValueError("invalid source extent")
            entries[n]=(d,t,size,width)
    total=sum(row[2] for row in entries.values())
    if same and not revalidate:
        return dict(snapshot=expected_snapshot,source_manifest_sha256=source_pin,referenced_bytes=total,
                    source_payload_copied=0,source_objects_verified=0,metadata_changed=False,remote_revalidated=False)
    existing=set(g.array_keys())
    if list(g.group_keys()) or any(not re.fullmatch(r"shard-[0-9]+\.(bin|idx)",n) for n in existing):
        raise ValueError("destination not dedicated")
    if same and existing!=set(entries):raise ValueError("existing snapshot membership mismatch")
    for n in existing-set(entries):del g[n]
    verified=set()
    for n,(d,t,size,width) in entries.items():
        shape=(size//width,)
        unchanged=n in existing and g[n].shape==shape and g[n].chunks==shape and g[n].dtype==np.dtype(t) and g[n].attrs.get("sha256")==d
        if same and not unchanged:raise ValueError("existing snapshot descriptor mismatch")
        if not unchanged:
            if n in existing:del g[n]
            a=g.create_array(n,shape=shape,chunks=shape,dtype=t,compressors=None)
            a.attrs["sha256"]=d
            session.store.set_virtual_ref(n+"/c/0",prefix+d,offset=0,length=size)
        # A repeated immutable URI and extent need exactly one proof in this
        # transaction. Across revisions, reverify all distinct source objects:
        # a content-addressed key alone does not enforce write-once storage.
        if (d,size) not in verified:
            base.verified_read(g,n,d)
            verified.add((d,size))
    if same:
        snapshot=expected_snapshot
    else:
        g.attrs["source_manifest_sha256"]=source_pin
        g.attrs["source_format"]=m["format"]
        g.attrs["source_prefix"]=prefix
        snapshot=session.commit("Verified content-addressed remote corpus")
    return dict(snapshot=snapshot,source_manifest_sha256=source_pin,referenced_bytes=total,
                source_payload_copied=0,source_objects_verified=len(verified),metadata_changed=not same,remote_revalidated=True)

def r2_build(source,verifier,account,source_bucket,source_prefix,repo_bucket,repo_prefix,requests_per_object=1,expected_snapshot=None,revalidate=False):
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
    return build_remote(source,verifier,storage,prefix,container,icechunk.Credentials.S3(icechunk.s3_credentials(from_env=True)),requests_per_object,expected_snapshot,revalidate)

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("source",type=Path);p.add_argument("--verifier",type=Path,required=True)
    for a in ("account","source-bucket","source-prefix","repo-bucket","repo-prefix"):p.add_argument("--"+a,required=True)
    p.add_argument("--requests-per-object",type=int,default=1)
    p.add_argument("--expected-snapshot",help="prior trusted snapshot ID; enables conflict-fenced update or no-op")
    p.add_argument("--revalidate",action="store_true",help="verify source objects even if reusing an identical snapshot")
    a=p.parse_args()
    print(json.dumps(r2_build(a.source,a.verifier,a.account,a.source_bucket,a.source_prefix,a.repo_bucket,a.repo_prefix,a.requests_per_object,a.expected_snapshot,a.revalidate)))

