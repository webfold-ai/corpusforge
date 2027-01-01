import json, tempfile, unittest
from pathlib import Path
from refresh_places import refresh
from test_places import A, B, source
from package_places import validate_pack, dump

class RefreshTests(unittest.TestCase):
    def test_stage_unchanged_and_next_release(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);base=root/'baseline.json';base.write_bytes(dump({'release':'2026-12-16.0','total':4}))
            calls=[]
            def collect(release,raw):
                calls.append(release);source(raw,release,A if release=='2026-12-16.0' else B)
            a=refresh(base,None,root/'a','2026-12-16.0',collect)
            self.assertEqual(a['state'],'new_candidate');self.assertFalse(a['publish'])
            (root/'a'/'private-unexpected.txt').write_text('not a pack file')
            same=refresh(base,root/'a',root/'same','2026-12-16.0',collect)
            self.assertEqual(same['state'],'unchanged_candidate');self.assertEqual(a['version'],same['version'])
            self.assertFalse((root/'same'/'private-unexpected.txt').exists())
            self.assertEqual(validate_pack(root/'same')['manifest_sha256'],a['manifest_sha256'])
            b=refresh(base,root/'same',root/'b','2026-12-30.0',collect)
            self.assertNotEqual(a['version'],b['version']);self.assertFalse(b['publish'])
            self.assertEqual(calls,['2026-12-16.0','2026-12-30.0'])
    def test_fail_closed_on_regression_quality_and_corruption(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);base=root/'baseline.json';base.write_bytes(dump({'release':'2026-12-16.0','total':4}))
            def collect(release,raw):source(raw,release,A)
            with self.assertRaises(ValueError):refresh(base,None,root/'old','2026-01-01.0',collect)
            with self.assertRaises(ValueError):refresh(base,None,root/'small','2026-12-30.0',lambda release,raw:source(raw,release,A[:1]))
            self.assertFalse((root/'old').exists());self.assertFalse((root/'small').exists())
            refresh(base,None,root/'a','2026-12-16.0',collect)
            (root/'a'/'places-000.json').write_bytes(b'corrupt')
            with self.assertRaises(ValueError):refresh(base,root/'a',root/'same','2026-12-16.0',collect)
            self.assertFalse((root/'same').exists())
