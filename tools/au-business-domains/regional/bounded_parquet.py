"""HTTP range reader with strict cap, no full-object download fallback."""
import io, re, subprocess, tempfile
class RangeReader(io.RawIOBase):
    def __init__(self,url,size,max_bytes=60_000_000,max_requests=100):
        self.url=url;self.size=size;self.pos=0;self.bytes=0;self.requests=0;self.max_bytes=max_bytes;self.max_requests=max_requests
    def readable(self):return True
    def seekable(self):return True
    def tell(self):return self.pos
    def seek(self,offset,whence=0):
        p=offset if whence==0 else self.pos+offset if whence==1 else self.size+offset
        if p<0:raise ValueError('negative offset')
        self.pos=p;return p
    def read(self,n=-1):
        n=self.size-self.pos if n<0 else min(n,self.size-self.pos)
        if n<=0:return b''
        if self.bytes+n>self.max_bytes or self.requests>=self.max_requests:raise IOError('download budget exhausted')
        start=self.pos;end=start+n-1
        with tempfile.NamedTemporaryFile() as headers:
            result=subprocess.run(['curl','-fsS','--proto','=https','--connect-timeout','10','--max-time','30','--max-filesize',str(n),'-r',f'{start}-{end}','-D',headers.name,self.url],check=True,stdout=subprocess.PIPE)
            with open(headers.name) as f: h=f.read()
        self.requests+=1; self.bytes+=len(result.stdout)
        if not re.search(fr'(?im)^content-range: bytes {start}-{end}/{self.size}\s*$',h) or len(result.stdout)!=n:raise IOError('unexpected HTTP range response')
        self.pos+=n;return result.stdout
    def readinto(self,b):
        d=self.read(len(b));b[:len(d)]=d;return len(d)
