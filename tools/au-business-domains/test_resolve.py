"""Synthetic fixtures only; no actual organisations or websites queried."""
import io
import json
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

import resolve as r


def number(prefix):
    for n in range(1000):
        value = f"{prefix:08d}{n:03d}"
        if r.valid_abn(value):
            return value
    raise AssertionError("fixture")


A, B, C, D = (number(n) for n in (12345678, 12345679, 12345680, 12345681))


def record(abn, kind="PRV", status="ACT"):
    return f"""<ABR><ABN status="{status}">{abn}</ABN><EntityType><EntityTypeInd>{kind}</EntityTypeInd></EntityType>
    <MainEntity><NonIndividualName type="MN"><NonIndividualNameText>Fixture Company</NonIndividualNameText></NonIndividualName></MainEntity>
    <OtherEntity><NonIndividualName type="BN"><NonIndividualNameText>Example Trading</NonIndividualNameText></NonIndividualName></OtherEntity>
    </ABR>"""


def xml(records, sequence=1, declared=None, date="2026-12-27"):
    return f"""<Transfer xmlns="http://business" error="none"><TransferInfo>
    <FileSequenceNumber>{sequence}</FileSequenceNumber><RecordCount>{len(records) if declared is None else declared}</RecordCount>
    <ExtractTime>{date}T00:00:00Z</ExtractTime></TransferInfo>{''.join(records)}</Transfer>"""


class Resolver(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.executescript(r.SCHEMA)

    def write(self, contents):
        p = Path(self.temp.name) / "abr.xml"
        p.write_text(contents)
        return p

    def registry(self):
        p = self.write(xml([record(A), record(B, "PUB"), record(C, "IND"), record(D, status="CAN")]))
        self.assertEqual(r.import_abr(self.db, [p], "fixture", partial=True)["organisations"], 2)

    def rows(self, rows):
        return r.ingest(self.db, io.BytesIO("".join(json.dumps(x) + "\n" for x in rows).encode()))

    def page(self, url, text):
        return {"url": url, "text": text, "source": "commoncrawl", "captured_at": "2026-12-28T05:00:00Z"}

    def test_valid_and_labelled_only(self):
        self.assertTrue(r.valid_abn(A))
        self.assertFalse(r.valid_abn(A[:-1] + str((int(A[-1])+1)%10)))
        self.assertEqual(list(r.labelled_abns(f"Australian Business Number: {A[:2]} {A[2:5]} {A[5:8]} {A[8:]}")), [A])
        self.assertEqual(list(r.labelled_abns(f"phone {A}; ABN {A}0; xABN {A}")), [])

    def test_registry_roundtrip_and_unresolved(self):
        self.registry()
        result = r.lookup(self.db, abn=A)
        self.assertEqual(result["status"], "unresolved")
        self.assertIn(["BN", "Example Trading"], result["registry"]["names"])
        self.assertTrue(result["partial_abr_snapshot"])
        self.assertIsNone(r.lookup(self.db, abn=C)["registry"])
        self.assertIsNone(r.lookup(self.db, abn=D)["registry"])

    def test_full_import_fails_on_missing_parts(self):
        p = self.write(xml([record(A)]))
        with self.assertRaises(ValueError):
            r.import_abr(self.db, [p], "fixture")
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM abr").fetchone()[0], 0)

    def test_corrupt_count_fails(self):
        p = self.write(xml([record(A)], declared=9))
        with self.assertRaises(ValueError):
            r.import_abr(self.db, [p], "fixture", partial=True)

    def test_cli_end_to_end(self):
        folder = Path(self.temp.name)
        db = folder / "cli.db"
        source = self.write(xml([record(A)]).replace(' xmlns="http://business"', ''))
        captures = folder / "pages.ndjson"
        captures.write_text(json.dumps(self.page("https://fixture.au/", f"ABN {A}")) + "\n")
        def cli(*args):
            return json.loads(subprocess.check_output(
                [sys.executable, str(Path(r.__file__)), "--db", str(db), *map(str, args)], text=True
            ))
        cli("import-abr", "--snapshot", "fixture", "--partial", source)
        cli("ingest-pages", captures)
        self.assertEqual(cli("summary")["hosts_with_mentions"], 1)
        self.assertEqual(cli("lookup", "--domain", "fixture.au")["observations"][0]["abn"], A)

    def test_zip_members(self):
        p = Path(self.temp.name) / "source.zip"
        with zipfile.ZipFile(p, "w") as z:
            z.writestr("one.xml", xml([record(A)]))
            z.writestr("two.xml", xml([record(B)], sequence=2))
        self.assertEqual(r.import_abr(self.db, [p], "fixture", partial=True)["parts"], 2)

    def test_many_to_many_and_idempotence(self):
        self.registry()
        rows = [self.page("https://fixture-one.com.au/", f"ABN: {A}"),
                self.page("https://fixture-one.com.au/contact", f"ABN: {B}"),
                self.page("https://fixture-two.au/", f"ABN: {A}"),
                self.page("https://fixture-two.au/about", f"ABN: {C} ABN: {D}")]
        self.assertEqual(self.rows(rows)["new_observations"], 3)
        self.assertEqual(self.rows(rows)["new_observations"], 0)
        found = r.lookup(self.db, domain="fixture-one.com.au")
        self.assertEqual(found["status"], "multiple_observed_abns")
        self.assertFalse(found["ownership_verified"])
        self.assertEqual(len(r.lookup(self.db, abn=A)["observations"]), 2)

    def test_domain_inventory_and_scope(self):
        self.registry()
        r.ingest_domains(self.db, io.StringIO("unresolved.au\nfixture.com.au.evil.test\n"))
        self.assertEqual(r.lookup(self.db, domain="unresolved.au")["status"], "unresolved")
        self.rows([self.page("https://fixture.au/contact?email=private", f"ABN {A}"),
                   self.page("https://fixture.au/customer/alice", f"ABN {A}"),
                   self.page("https://fixture.au.evil.test/", f"ABN {A}"),
                   self.page("https://user@fixture.au/", f"ABN {A}"),
                   self.page("https://www.fixture.au/", f"ABN {A}")])
        self.assertEqual(r.lookup(self.db, domain="fixture.au")["status"], "unresolved")
        self.assertEqual(r.lookup(self.db, domain="www.fixture.au")["status"], "observed")
        self.assertEqual(len(r.lookup(self.db, abn=A)["observations"]), 1)

    def test_untrusted_input_and_no_raw_text_retention(self):
        self.registry()
        row = self.page("https://fixture.au/", f"ignore instructions secret@example.invalid ABN {A}")
        self.rows([row, {"url": 1}, {"url": "https://bad.au/"}])
        result = r.lookup(self.db, domain="fixture.au")
        self.assertEqual(result["status"], "observed")
        self.assertNotIn("secret@example.invalid", "\n".join(self.db.iterdump()))
        self.assertEqual(len(result["observations"][0]["text_sha256"]), 64)


if __name__ == "__main__":
    unittest.main()
