#!/usr/bin/env python3
"""Local single-writer Icechunk projection of verified Corpusforge token shards.

This is a derivative read view, not a new authoritative corpus store. Source
files must remain immutable and available. SHA-256 is checked during build
and on verified reads; mtime alone is not an integrity guarantee.
"""
import argparse
import datetime
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess
import time
import icechunk
import zarr
import numpy as np

MAX_BYTES=8*1024*1024
MAX_FILES=4096

def sha(data):return hashlib.sha256(data).hexdigest()

def build(source, repo_path, verifier):
    source=source.resolve(strict=True);repo_path=repo_path.resolve()
    if repo_path.exists() or source==repo_path or source in repo_path.parents:
        raise ValueError("fresh separate repository required")
    # Reuse existing token integrity verification, including offsets and totals.
    subprocess.run([str(verifier.resolve()),"verify",str(source)],check=True,stdout=subprocess.DEVNULL)
    manifest=(source/"manifest.json").read_bytes()
    m=json.loads(manifest);prefix=source.as_uri()+"/"
    if m["format"]!="corpusforge-tokshard-v1" or len(m["shards"])*2>MAX_FILES:
        raise ValueError("unsupported manifest")
    dtype={"u16":"<u2","u32":"<u4"}[m["dtype"]]
    c=icechunk.RepositoryConfig()
    c.set_virtual_chunk_container(icechunk.VirtualChunkContainer(prefix,icechunk.local_filesystem_store(str(source))))
    repo=icechunk.Repository.create(icechunk.local_filesystem_storage(str(repo_path)),config=c,
        authorize_virtual_chunk_access={prefix:icechunk.Credentials.LocalFileSystemAccess()})
    session=repo.writable_session("main");g=zarr.group(store=session.store,zarr_format=3)
    g.attrs["source_manifest_sha256"]=sha(manifest)
    g.attrs["source_format"]=m["format"]
    total=0
    for s in m["shards"]:
        for name,expected,dt in [(s["file"],s["sha256"],dtype),(s["index_file"],s["index_sha256"],"<u8")]:
            if not re.fullmatch(r"shard-[0-9]+\.(bin|idx)",name):raise ValueError("unsafe shard name")
            f=source/name;st=f.stat();w=np.dtype(dt).itemsize
            if f.is_symlink() or not f.is_file() or not 0<st.st_size<=MAX_BYTES or st.st_size%w:
                raise ValueError("unsupported shard extent")
            raw=f.read_bytes()
            if sha(raw)!=expected:raise ValueError("source digest mismatch")
            a=g.create_array(name,shape=(len(raw)//w,),chunks=(len(raw)//w,),dtype=dt,compressors=None)
            a.attrs["sha256"]=expected
            # Icechunk's timestamp precision is seconds. The SHA remains authoritative.
            checksum=datetime.datetime.fromtimestamp(math.ceil(st.st_mtime),datetime.timezone.utc)
            session.store.set_virtual_ref(name+"/c/0",f.as_uri(),offset=0,length=len(raw),checksum=checksum)
            total+=len(raw)
    snapshot=session.commit("Verified Corpusforge shard references")
    return repo,snapshot,total,sha(manifest)

def verified_read(group,name,expected):
    if not re.fullmatch(r"shard-[0-9]+\.(bin|idx)",name):raise ValueError("unsafe shard name")
    a=group[name]
    if a.nbytes>MAX_BYTES or a.attrs["sha256"]!=expected:raise ValueError("extent or identity mismatch")
    data=a[:]
    if sha(data.tobytes())!=expected:raise ValueError("virtual chunk content mismatch")
    return data

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("source",type=Path);p.add_argument("repo",type=Path);p.add_argument("--verifier",type=Path,required=True)
    a=p.parse_args();t=time.perf_counter()
    repo,snapshot,total,digest=build(a.source,a.repo,a.verifier);build_ms=(time.perf_counter()-t)*1000
    group=zarr.open_group(store=repo.readonly_session(snapshot_id=snapshot).store,mode="r")
    source=(a.source/"manifest.json").read_bytes()
    assert sha(source)==digest
    m=json.loads(source);t=time.perf_counter()
    for s in m["shards"]:
        for name,expected in [(s["file"],s["sha256"]),(s["index_file"],s["index_sha256"])]:
            verified_read(group,name,expected)
    read_ms=(time.perf_counter()-t)*1000
    print(json.dumps(dict(snapshot=snapshot,source_manifest_sha256=digest,referenced_bytes=total,
        repository_bytes=sum(f.stat().st_size for f in a.repo.rglob("*") if f.is_file()),
        build_ms=build_ms,verified_read_all_ms=read_ms,source_payload_copied=0,verified=True)))
