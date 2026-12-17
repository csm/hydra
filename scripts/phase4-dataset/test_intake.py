import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "intake", Path(__file__).with_name("intake.py")
)
intake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(intake)


class IntakeTests(unittest.TestCase):
    def test_jsonl_strict(self):
        self.assertEqual(
            intake.jsonl(b'{"question":"Q","answer":"A"}\n', 1), [("Q", "A")]
        )
        for raw in (
            b'{"question":"Q","question":"R","answer":"A"}\n',
            b'{"question":"Q","answer":"A"}',
            b'{"question":"Q","answer":NaN}\n',
            b'{"question":"Q","answer":"A","extra":0}\n',
            b"\xff\n",
        ):
            with self.subTest(raw=raw), self.assertRaises((ValueError, UnicodeError)):
                intake.jsonl(raw, 1)

    def test_unicode_whitespace(self):
        self.assertEqual(intake.normalized("  e\u0301\u00a0\u2029x  "), "\u00e9 x")
        self.assertEqual(intake.normalized("a\u200bb"), "a\u200bb")

    def test_wrong_source_rejected(self):
        with self.assertRaises(ValueError):
            intake.verified(__file__, intake.SOURCES["gsm1k-test"])

    def test_arrow_schema_rejected(self):
        import pyarrow as pa

        output = pa.BufferOutputStream()
        with pa.ipc.new_stream(
            output, pa.schema([("question", pa.string()), ("answer", pa.string())])
        ) as writer:
            writer.write_batch(
                pa.record_batch([["Q"], ["1"]], names=["question", "answer"])
            )
        with self.assertRaises(ValueError):
            intake.arrow(output.getvalue().to_pybytes())


class ArrowNegativeTests(unittest.TestCase):
    @staticmethod
    def stream(questions, answers):
        import pyarrow as pa

        output = pa.BufferOutputStream()
        schema = pa.schema([("question", pa.string()), ("answer", pa.int64())])
        with pa.ipc.new_stream(output, schema) as writer:
            writer.write_batch(pa.record_batch([questions, answers], schema=schema))
        return output.getvalue().to_pybytes()

    def test_oversized_json_record(self):
        with self.assertRaises(ValueError):
            intake.jsonl(b'{"question":"' + b"x" * 70000 + b'","answer":"a"}\n', 1)

    def test_null_oversize_and_trailing_arrow(self):
        for raw, reason in (
            (self.stream([None], [1]), "Arrow null"),
            (self.stream(["x" * (intake.LIMITS["string_utf8_bytes"] + 1)], [1]),
             "Arrow string size"),
            (self.stream(["Q"] * 1205, [1] * 1205) + b"extra", "Arrow trailing bytes"),
        ):
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                intake.arrow(raw)

    def test_invalid_utf8_arrow(self):
        import pyarrow as pa
        import struct

        questions = pa.Array.from_buffers(
            pa.string(),
            1,
            [None, pa.py_buffer(struct.pack("<ii", 0, 1)), pa.py_buffer(b"\xff")],
        )
        with self.assertRaises(pa.ArrowInvalid):
            intake.arrow(self.stream(questions, pa.array([1], type=pa.int64())))

    def test_sources_verified_before_parsing(self):
        from unittest.mock import patch
        from types import SimpleNamespace

        args = SimpleNamespace(
            gsm8k_train="a", gsm8k_test="b", gsm1k_test="c", output="out"
        )
        with patch.object(
            intake, "verified", side_effect=[b"ok", ValueError("bad pin")]
        ), patch.object(intake, "jsonl") as parser:
            with self.assertRaises(ValueError):
                intake.run(args)
            parser.assert_not_called()

    def test_fifo_rejected(self):
        import os
        import tempfile

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fifo"
            os.mkfifo(path)
            with self.assertRaises(ValueError):
                intake.verified(path, intake.SOURCES["gsm1k-test"])


if __name__ == "__main__":
    unittest.main()
