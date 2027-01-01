import tempfile, unittest, shutil, json, sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from publish import publish, validated
class Publish(unittest.TestCase):
    def test_pointer_after_verification_and_corrupt_remote(self):
        root=Path(__file__).resolve().parents[1]/"pilot"
        files,pointer=validated(root)
        for corrupt in [False,True]:
            calls=[];remote={}
            def fake(args,**kw):
                method=args[args.index("s3api")+1];key=args[args.index("--key")+1];calls.append((method,key))
                if method=="put-object":
                    remote[key]=Path(args[args.index("--body")+1]).read_bytes()
                else:
                    Path(args[-1]).write_bytes(b"corrupt" if corrupt and key!="latest.json" else remote[key])
            if corrupt:
                with self.assertRaises(ValueError):publish(root,"test-bucket",None,1,fake)
                self.assertNotIn(("put-object","latest.json"),calls)
            else:
                self.assertEqual(publish(root,"test-bucket",None,1,fake),len(files)+1)
                self.assertEqual(calls[-2:],[("put-object","latest.json"),("get-object","latest.json")])
