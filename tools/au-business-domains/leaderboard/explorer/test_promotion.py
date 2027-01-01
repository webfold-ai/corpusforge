import shutil,tempfile,unittest
from pathlib import Path
from test_places import fixtures
from verify_promotion import verify_staged,verify_promotion
class PromotionTests(unittest.TestCase):
    def test_distinct_stage_and_public_receipt(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)/'packs';fixtures(root);candidate=root/'pack-b';back=root/'readback';shutil.copytree(candidate,back)
            stage=verify_staged(candidate,back);self.assertEqual(stage['state'],'verified_readback_not_promoted')
            previous=root/'legacy'/'manifest.json';current=(candidate/'manifest.json').read_bytes()
            old=previous.read_bytes()
            receipt=verify_promotion(candidate,back,previous,lambda v=None:current if v is None else old)
            self.assertEqual(receipt['state'],'verified_public_manifests')
            with self.assertRaises(ValueError):verify_promotion(candidate,back,previous,lambda v=None:old)
            with self.assertRaises(ValueError):verify_promotion(candidate,back,previous,lambda v=None:current)
            (back/'places-000.json').write_bytes(b'bad')
            with self.assertRaises(ValueError):verify_staged(candidate,back)
