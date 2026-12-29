"""Exercise actual subprocess MCP stdio against a synthetic, populated snapshot."""
import hashlib
import io
import json
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import resolve
import mcp_server
from test_resolve import A, B, C, D, record, xml


class McpProtocol(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        self.path = root / "fixture.db"
        source = root / "abr.xml"
        source.write_text(xml([record(A), record(B, "PUB"), record(C, "IND"), record(D, status="CAN")]))
        with sqlite3.connect(self.path) as db:
            db.executescript(resolve.SCHEMA)
            resolve.import_abr(db, [source], "test-snapshot", partial=True)
            rows = [{"url": url, "source": "webfold", "captured_at": "2026-12-28T00:00:00Z", "text": f"ABN {abn}"}
                    for url, abn in [("https://fixture.au/", A), ("https://fixture.au/contact", B),
                                     ("https://fixture-two.au/", A), ("https://other.au/", C)]]
            resolve.ingest(db, io.BytesIO("".join(json.dumps(x)+"\n" for x in rows).encode()))
        self.command = [sys.executable, str(Path(mcp_server.__file__)), "--db", str(self.path)]

    def run_messages(self, *requests):
        raw = "".join(json.dumps(x)+"\n" for x in requests)
        proc = subprocess.run(self.command, input=raw, capture_output=True, text=True, check=True)
        self.assertEqual(proc.stderr, "")
        return [json.loads(x) for x in proc.stdout.splitlines()]

    @staticmethod
    def rpc(id_, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method, "params": params or {}}
        if id_ is not None:
            msg["id"] = id_
        return msg

    def call(self, id_, tool_name, **args):
        return self.rpc(id_, "tools/call", {"name": tool_name, "arguments": args})

    def payload(self, response):
        self.assertFalse(response["result"]["isError"])
        return json.loads(response["result"]["content"][0]["text"])

    def test_initialize_list_and_real_lookup_in_both_directions(self):
        replies = self.run_messages(
            self.rpc(1, "initialize", {"protocolVersion": "2025-11-25"}),
            self.rpc(None, "notifications/initialized"), self.rpc(2, "tools/list"),
            self.call(3, "business_lookup_domain", domain="fixture.au"),
            self.call(4, "business_lookup_abn", abn=A),
            self.call(5, "business_search_names", name=" FIXTURE "),
            self.call(6, "business_lookup_abn", abn=C),
        )
        self.assertEqual([x["id"] for x in replies], [1, 2, 3, 4, 5, 6])
        self.assertEqual(replies[0]["result"]["protocolVersion"], "2025-11-25")
        self.assertEqual({t["name"] for t in replies[1]["result"]["tools"]}, set(mcp_server.FIELDS))
        self.assertTrue(all(t["annotations"]["readOnlyHint"] for t in replies[1]["result"]["tools"]))
        domain = self.payload(replies[2])
        self.assertEqual(domain["status"], "multiple_observed_abns")
        self.assertFalse(domain["ownership_verified"])
        self.assertEqual({o["abn"] for o in domain["observations"]}, {A, B})
        abn = self.payload(replies[3])
        self.assertEqual({o["host"] for o in abn["observations"]}, {"fixture.au", "fixture-two.au"})
        self.assertEqual({c["abn"] for c in self.payload(replies[4])["candidates"]}, {A, B})
        self.assertIsNone(self.payload(replies[5])["registry"])

    def test_pagination_preserves_ambiguity_and_empty_page_status(self):
        a, b, c = self.run_messages(
            self.call(1, "business_lookup_domain", domain="fixture.au", limit=1),
            self.call(2, "business_lookup_domain", domain="fixture.au", limit=1, offset=1),
            self.call(3, "business_lookup_domain", domain="fixture.au", limit=1, offset=2),
        )
        a, b, c = (self.payload(x) for x in (a, b, c))
        self.assertEqual(a["next_offset"], 1)
        self.assertNotEqual(a["observations"][0]["abn"], b["observations"][0]["abn"])
        self.assertEqual(c["status"], "multiple_observed_abns")
        self.assertFalse(c["observations"])

    def test_invalid_inputs_no_path_override_no_mutation(self):
        before = hashlib.sha256(self.path.read_bytes()).hexdigest()
        responses = self.run_messages(
            self.call(1, "business_lookup_abn", abn=123),
            self.call(2, "business_lookup_domain", domain="https://fixture.au/"),
            self.call(3, "business_lookup_domain", domain="fixture.au", db="/etc/passwd"),
            self.call(4, "business_lookup_domain", domain="fixture.au", limit=True),
            self.call(5, "business_search_names", name="%"),
            self.call(6, "drop_table", db="fixture"),
            self.rpc(None, "tools/call", {"name": "drop_table"}),
        )
        self.assertEqual(len(responses), 6)
        self.assertTrue(all(x["result"]["isError"] for x in responses[:5]))
        self.assertEqual(responses[5]["error"]["code"], -32602)
        self.assertEqual(before, hashlib.sha256(self.path.read_bytes()).hexdigest())

    def test_oversize_and_parse_error_recover(self):
        proc = subprocess.run(self.command, input=("x"*20000+"\n{\n"+json.dumps(self.rpc(1, "ping"))+"\n"),
                              capture_output=True, text=True, check=True)
        a, b, c = map(json.loads, proc.stdout.splitlines())
        self.assertEqual(a["error"]["code"], -32600)
        self.assertEqual(b["error"]["code"], -32700)
        self.assertEqual(c["result"], {})

    def test_missing_database_fails_closed(self):
        missing = self.path.with_name("missing.db")
        proc = subprocess.run([*self.command[:-1], str(missing)], input="", capture_output=True, text=True)
        self.assertEqual(proc.returncode, 1)
        self.assertFalse(missing.exists())


if __name__ == "__main__":
    unittest.main()
