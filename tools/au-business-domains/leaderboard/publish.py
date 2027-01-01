#!/usr/bin/env python3
"""Verify and publish a Rust leaderboard snapshot using an authorised S3-compatible CLI."""
import argparse
import concurrent.futures
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

DIGEST = re.compile("[0-9a-f]{64}")
KEY = re.compile(r"(?:hosts/(?:all|[0-9a-f]{1,4})|rank/[0-9]{6}|cohort/(?:[a-z]{2,3}\.)?(?:gov|edu|tas)\.au/[0-9]{6})\.json")
MAX_OBJECT = 2*1024*1024

def validated(root):
    pointer_path = root/"latest.json"
    if pointer_path.is_symlink() or pointer_path.stat().st_size > 4096:
        raise ValueError("invalid pointer")
    pointer = json.loads(pointer_path.read_bytes())
    snap = pointer.get("snapshot","")
    if pointer.get("schema") != "webfold.au-retrievability.v1" or not DIGEST.fullmatch(snap):
        raise ValueError("invalid snapshot id/schema")
    path = root/"snapshots"/snap
    manifest_path = path/"manifest.json"
    if manifest_path.is_symlink() or manifest_path.stat().st_size > MAX_OBJECT:
        raise ValueError("invalid manifest")
    manifest = json.loads(manifest_path.read_bytes())
    if manifest.get("snapshot") != snap or manifest.get("schema") != pointer["schema"]:
        raise ValueError("manifest mismatch")
    files = []
    for key,digest in manifest["objects"].items():
        if not KEY.fullmatch(key) or not DIGEST.fullmatch(digest):
            raise ValueError("invalid object key or digest")
        f = path/key
        if f.is_symlink() or not f.resolve().is_relative_to(path.resolve()) or f.stat().st_size > MAX_OBJECT:
            raise ValueError("invalid object")
        if hashlib.sha256(f.read_bytes()).hexdigest()!=digest:
            raise ValueError("local object digest mismatch")
        files.append((f.relative_to(root).as_posix(),f))
    files.append((manifest_path.relative_to(root).as_posix(),manifest_path))
    return files, pointer_path

def publish(root,bucket,endpoint,concurrency,invoke=subprocess.run):
    files,pointer=validated(root)
    def transfer(item):
        key,path=item
        args=["aws","--no-cli-pager"]
        if endpoint:
            args+=["--endpoint-url",endpoint]
        args+=["s3api"]
        expected=hashlib.sha256(path.read_bytes()).digest()
        invoke(args+["put-object","--bucket",bucket,"--key",key,"--body",str(path),"--content-type","application/json"],
               check=True,stdout=subprocess.DEVNULL,timeout=120)
        with tempfile.TemporaryDirectory() as d:
            dest=Path(d)/"verify"
            invoke(args+["get-object","--bucket",bucket,"--key",key,str(dest)],
                   check=True,stdout=subprocess.DEVNULL,timeout=120)
            if hashlib.sha256(dest.read_bytes()).digest()!=expected:
                raise ValueError("remote readback mismatch: "+key)
    # Bounded parallel immutable objects; pointer moves only after all succeed.
    with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as pool:
        list(pool.map(transfer,files))
    transfer(("latest.json",pointer))
    return len(files)+1

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("snapshot_dir", type=Path)
    ap.add_argument("--bucket", required=True)
    ap.add_argument("--endpoint-url", help="your authorised R2/S3 API endpoint; default AWS")
    ap.add_argument("--concurrency", type=int, default=8)
    ap.add_argument("--publish",action="store_true",help="perform writes; default only verifies local files")
    args=ap.parse_args()
    if not 1<=args.concurrency<=16:ap.error("concurrency must be 1..16")
    if not re.fullmatch("[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]",args.bucket):ap.error("invalid bucket")
    files,_=validated(args.snapshot_dir)
    if not args.publish:
        print(json.dumps({"validated_objects":len(files)+1,"published":False}));return
    n=publish(args.snapshot_dir,args.bucket,args.endpoint_url,args.concurrency)
    print(json.dumps({"verified_objects":n,"published":True}))
if __name__=="__main__":main()
