import sqlite3, tempfile, unittest
from pathlib import Path
from resolve import SCHEMA, import_abr
from test_resolve import record,xml,A,B,C,D
from priority import rows,load_industry,load_metro
class Priority(unittest.TestCase):
    def test_priority_geo_and_no_guessed_industry(self):
        def located(abn,state,postcode,kind="PRV"):
            return record(abn,kind).replace("</MainEntity>",f"<BusinessAddress><AddressDetails><State>{state}</State><Postcode>{postcode}</Postcode></AddressDetails></BusinessAddress></MainEntity>")
        with tempfile.TemporaryDirectory() as tmp:
            p=Path(tmp)/"a.xml";p.write_text(xml([located(A,"TAS","7000"),located(B,"VIC","3000"),located(C,"NSW","2000","IND"),record(D)]))
            db=sqlite3.connect(":memory:");db.executescript(SCHEMA);import_abr(db,[p],"fixture",partial=True)
            items=list(rows(db,{("VIC","3000"):"Greater Melbourne"},{A:("M","fixture-approved")}))
            self.assertEqual([x["region"] for x in items],["Tasmania","Greater Melbourne","unknown"])
            self.assertEqual(items[0]["industry"],"M")
            self.assertEqual(items[1]["industry"],"unknown")
            self.assertEqual(items[0]["action"],"resolve_from_existing_corpus")
            self.assertTrue(items[0]["partial"])
            self.assertNotIn(C,[x["abn"] for x in items])
            db.close()
    def test_ambiguous_region_and_industry_fail_closed(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d)/"metro.csv";p.write_text("state,postcode,region\nVIC,3000,Greater Melbourne\nVIC,3000,Other\n");self.assertEqual(load_metro(p),{})
            p=Path(d)/"industry.csv";p.write_text(f"abn,division,evidence_ref\n{A},M,fixture1\n{A},S,fixture2\n");self.assertEqual(load_industry(p),{})
