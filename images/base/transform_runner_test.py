import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path


MODULE_PATH = Path(__file__).with_name("transform_runner.py")
SPEC = importlib.util.spec_from_file_location("ledger_transform_runner", MODULE_PATH)
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)


class TransformRunnerTest(unittest.TestCase):
    def setUp(self):
        self.temporary_directory = tempfile.TemporaryDirectory()
        self.work = Path(self.temporary_directory.name)
        runner.WORK = str(self.work)
        runner.MANIFEST = str(self.work / "manifest.json")
        runner.STATUS = str(self.work / "status.json")

    def tearDown(self):
        self.temporary_directory.cleanup()

    def write_python_manifest(self, source, input_ids=None):
        (self.work / "script.py").write_text(source, encoding="utf-8")
        (self.work / "manifest.json").write_text(
            json.dumps(
                {
                    "kind": "python",
                    "script_file": str(self.work / "script.py"),
                    "output": str(self.work / "output.parquet"),
                    "inputs": [],
                    "input_ids": input_ids or [],
                }
            ),
            encoding="utf-8",
        )

    def test_zero_system_exit_writes_success_status(self):
        self.write_python_manifest(
            "import os\n"
            "import sys\n"
            "from pathlib import Path\n"
            "Path(os.environ['LEDGER_OUTPUT_PATH']).write_text('output')\n"
            "sys.exit(0)\n"
        )

        runner.main()

        status = json.loads((self.work / "status.json").read_text(encoding="utf-8"))
        self.assertTrue(status["ok"])
        self.assertEqual((self.work / "output.parquet").read_text(encoding="utf-8"), "output")

    def test_python_receives_imported_file_ids_from_manifest(self):
        self.write_python_manifest(
            "import os\n"
            "from pathlib import Path\n"
            "Path(os.environ['LEDGER_OUTPUT_PATH']).write_text(os.environ['LEDGER_INPUT_IDS'])\n",
            input_ids=["import-billing", "import-booking"],
        )

        runner.main()

        self.assertEqual(
            (self.work / "output.parquet").read_text(encoding="utf-8"),
            os.pathsep.join(["import-billing", "import-booking"]),
        )

    def test_nonzero_system_exit_remains_a_failure(self):
        self.write_python_manifest("import sys\nsys.exit(7)\n")

        with self.assertRaises(SystemExit) as caught:
            runner.main()

        self.assertEqual(caught.exception.code, 1)
        status = json.loads((self.work / "status.json").read_text(encoding="utf-8"))
        self.assertFalse(status["ok"])
        self.assertIn("status 7", status["error"])


if __name__ == "__main__":
    unittest.main()
