"""No-cloud regression for the remote virtual-reference path using actual Icechunk."""
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
import importlib.util
import json
from pathlib import Path
import re
import sys
import threading
import time
import tempfile
import icechunk
spec=importlib.util.spec_from_file_location("remote",Path(__file__).with_name("virtual-shards-r2.py"))
remote=importlib.util.module_from_spec(spec);spec.loader.exec_module(remote)
source,verifier=map(Path,sys.argv[1:3])
changed=Path(sys.argv[3]) if len(sys.argv)>3 else None
m=json.loads((source/"manifest.json").read_bytes())
objects={s[k]: (source/s[n]).read_bytes() for s in m["shards"] for k,n in [("sha256","file"),("index_sha256","index_file")]}
reads=[]
class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_HEAD(self):self.reply(False)
    def do_GET(self):self.reply(True)
    def reply(self,body):
        digest=self.path.rsplit("/",1)[-1]
        if digest not in objects:self.send_error(404);return
        raw=objects[digest];r=self.headers.get("Range");start,end=0,len(raw)-1
        if r:
            match=re.fullmatch(r"bytes=(\d+)-(\d+)",r)
            assert match,r
            start,end=map(int,match.groups())
            end=min(end,len(raw)-1)
        self.send_response(206 if r else 200)
        self.send_header("Content-Length",str(end-start+1))
        self.send_header("ETag",'"'+digest+'"')
        self.send_header("Last-Modified","Fri, 01 Jan 2027 00:00:00 GMT")
        self.send_header("Accept-Ranges","bytes")
        if r:self.send_header("Content-Range",f"bytes {start}-{end}/{len(raw)}")
        self.end_headers()
        if body:reads.append(end-start+1);self.wfile.write(raw[start:end+1])
server=ThreadingHTTPServer(("127.0.0.1",0),Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
prefix=f"http://127.0.0.1:{server.server_port}/objects/"
try:
    def run(requests=1):
        return remote.build_remote(source,verifier,icechunk.in_memory_storage(),prefix,icechunk.http_store(opts={"allow_http":"true"}),icechunk.Credentials.HttpAccess(),requests)
    for requests in (18,1):
        for trial in range(3):
            reads.clear();start=time.monotonic()
            result=run(requests)
            assert sum(reads)==sum(map(len,objects.values()))
            if requests==1:assert len(reads)==len(objects)
            print(json.dumps(dict(result,requests_per_object=requests,trial=trial,remote_reads=len(reads),remote_bytes=sum(reads),ms=(time.monotonic()-start)*1000)),flush=True)
    if changed:
        with tempfile.TemporaryDirectory() as tmp:
            storage=lambda:icechunk.local_filesystem_storage(tmp)
            def persistent(src,**kwargs):
                reads.clear()
                t=time.monotonic()
                result=remote.build_remote(src,verifier,storage(),prefix,icechunk.http_store(opts={"allow_http":"true"}),icechunk.Credentials.HttpAccess(),**kwargs)
                print(json.dumps(dict(result,remote_reads=len(reads),remote_bytes=sum(reads),ms=(time.monotonic()-t)*1000)),flush=True)
                return result
            first=persistent(source)
            pin=first["snapshot"]
            no_op=persistent(source,expected_snapshot=pin)
            assert no_op["snapshot"]==pin and not no_op["metadata_changed"] and reads==[]
            validated=persistent(source,expected_snapshot=pin,revalidate=True)
            assert validated["snapshot"]==pin and len(reads)==len(objects)
            cm=json.loads((changed/"manifest.json").read_bytes())
            objects.update({shard[k]:(changed/shard[n]).read_bytes() for shard in cm["shards"] for k,n in [("sha256","file"),("index_sha256","index_file")]})
            result=persistent(changed,expected_snapshot=pin)
            assert result["snapshot"]!=pin and result["metadata_changed"]
            assert result["source_objects_verified"]==len({shard[k] for shard in cm["shards"] for k in ("sha256","index_sha256")})
            try:persistent(source,expected_snapshot=pin)
            except ValueError as e:assert "conflict" in str(e)
            else:raise AssertionError("stale prior snapshot accepted")
            key=next(iter(objects));original=objects[key]
            objects[key]=bytes([original[0]^1])+original[1:]
            try:persistent(changed,expected_snapshot=result["snapshot"],revalidate=True)
            except ValueError as e:assert "mismatch" in str(e)
            else:raise AssertionError("corrupt referenced object accepted")
            objects[key]=original
            assert persistent(changed,expected_snapshot=result["snapshot"])["snapshot"]==result["snapshot"]
            print("persistent reuse, revalidation, delta commit and stale snapshot controls passed")
    key=next(iter(objects));objects[key]=bytes([objects[key][0]^1])+objects[key][1:]
    try:run()
    except ValueError as e: assert "mismatch" in str(e)
    else:raise AssertionError("tampered remote object accepted")
    print("tamper rejected")
finally:server.shutdown()
