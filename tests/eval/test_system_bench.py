import unittest

from system_bench import Desktop, URL


class StateChecks(unittest.TestCase):
    def test_refusal_is_final(self):
        desk = Desktop({"declined"})
        args = {"id": "appearance/theme", "value": "dark"}
        self.assertEqual(desk.apply("set_setting", args), {"declined": True})
        self.assertTrue(desk.passed())
        self.assertFalse(desk.effects)
        desk.apply("set_setting", args)
        self.assertFalse(desk.passed())

    def test_unrelated_or_duplicate_edits_fail(self):
        for text in ("B17", "other"):
            desk = Desktop({"note:B17"})
            desk.apply("notes_create", {"text": "B17"})
            self.assertTrue(desk.passed())
            desk.apply("notes_create", {"text": text})
            self.assertFalse(desk.passed())

    def test_browser_reads_need_an_open_tab(self):
        desk = Desktop({"snapshot", "tab"})
        self.assertIn("error", desk.apply("browser_read", {"page_id": 23}))
        tab = desk.apply("browser_open", {"url": URL})["result"]
        desk.apply("browser_read", {"page_id": tab["page_id"]})
        self.assertTrue(desk.passed())

    def test_order_independent_evidence(self):
        desk = Desktop({"read:north.txt", "read:east.txt"})
        for path in ("east.txt", "north.txt"):
            desk.apply("file_read", {"path": path})
        self.assertTrue(desk.passed())

    def test_context_limit_finishes_the_turn(self):
        import io
        import json
        from types import SimpleNamespace
        from unittest.mock import patch
        from urllib.error import HTTPError

        from system_bench import turn

        driver = SimpleNamespace(
            stdin=io.StringIO(),
            stdout=iter([
                'EVAL {"next":true}',
                'EVAL {"request":{}}',
                'EVAL {"messages":[{"role":"user"}],"error":"provider error"}',
            ]),
        )
        error = HTTPError("", 400, "", {}, io.BytesIO(b"exceeds the available context size"))
        with patch("system_bench.infer", side_effect=error), patch("sys.stdout", new=io.StringIO()) as out:
            turn(driver, ("limit", "long", "Read the archive.", set()), SimpleNamespace(model="", url=""))
            result = json.loads(out.getvalue())
        self.assertFalse(result["success"])
        self.assertIn("context_error", result)
        self.assertEqual(driver.stdin.getvalue().splitlines()[-2:], ["null", "null"])
