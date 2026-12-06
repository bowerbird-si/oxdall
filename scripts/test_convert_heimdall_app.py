"""Offline converter tests with only synthetic source files."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest

SCRIPT = Path(__file__).with_name("convert-heimdall-app.py")
PHP = r'''<?php
namespace App\SupportedApps\Example;
class Example {
    protected function url($endpoint) {
        return parent::normaliseurl($this->config->url) . 'api/' . $endpoint
            . '?key=' . $this->config->apikey;
    }
    function attrs() {
        $key = $this->config->token;
        return ['headers' => ['Authorization' => 'Bearer ' . $key]];
    }
    function test() {
        parent::appTest($this->url('version'), $this->attrs());
    }
    function livestats() {
        // parent::execute($this->url('fake-comment'));
        $quoted = 'parent::execute($this->url("fake-string"))';
        $resp = json_decode(parent::execute($this->url('stats'), $this->attrs())->getBody());
        return ['Count' => $resp->counts['total']];
    }
}
'''
BLADE = '''
{!! Form::text('config[override_url]', null) !!}
{!! Form::input('password', 'config[token]', '') !!}
{!! Form::hidden('config[ignore_tls]', 0) !!}
<input type="checkbox" name="config[ignore_tls]">
<select name="config[mode]"><option value="basic">Basic</option></select>
'''


class Converter(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def app(self, name="Example", php=PHP, blade=BLADE, enhanced=True):
        folder = self.root / name
        folder.mkdir()
        (folder / "app.json").write_text(json.dumps({"appid": "a" * 40, "enhanced": enhanced}))
        (folder / f"{name}.php").write_text(php)
        (folder / "config.blade.php").write_text(blade)
        return folder

    @staticmethod
    def invoke(*args, check=True):
        return subprocess.run([sys.executable, "-I", str(SCRIPT), *map(str, args)],
                              capture_output=True, text=True, check=check, timeout=4)

    def test_ast_request_paths_headers_fields_and_stats(self):
        result = self.invoke(self.app(), "--json-diagnostics")
        draft, report = tomllib.loads(result.stdout), json.loads(result.stderr)
        self.assertEqual(report["tier"], "declarative_draft")
        self.assertEqual([r["endpoint"] for r in report["endpoints"]], ["api/version", "api/stats"])
        self.assertEqual(draft["poll"][0]["auth"], [
            {"type": "query", "name": "key", "field": "apikey"},
            {"type": "header", "name": "Authorization", "field": "token", "prefix": "Bearer "},
        ])
        self.assertEqual(draft["pairs"][0]["path"], "counts.total")
        fields = {f["key"]: f for f in draft["fields"]}
        self.assertEqual(fields["token"]["kind"], "secret")
        self.assertEqual(fields["ignore_tls"]["kind"], "checkbox")
        self.assertEqual(fields["mode"]["options"], [{"value": "basic", "label": "Basic"}])

    def test_opaque_constructs_are_not_run_or_mistaken_for_get(self):
        # If executed, the source would write a marker. The converter reads syntax only.
        marker = self.root / "should-not-exist"
        php = PHP.replace("class Example {", f"""
file_put_contents('{marker}', 'run');
class Example {{
    protected $method = 'POST';
    public function login() {{ return curl_init(); }}
""")
        report = json.loads(self.invoke(self.app(php=php), "--json-diagnostics").stderr)
        self.assertFalse(marker.exists())
        self.assertEqual(report["tier"], "adapter_review")
        self.assertTrue(all(row["method"] == "POST" for row in report["endpoints"]))

    def test_dynamic_path_does_not_turn_into_request(self):
        php = PHP.replace("'stats'", "$this->makePath($data)")
        result = self.invoke(self.app(php=php), "--json-diagnostics")
        self.assertEqual(json.loads(result.stderr)["tier"], "manual_review")
        self.assertNotIn("poll", tomllib.loads(result.stdout))

    def test_xml_and_basic_auth_in_indexed_request_attributes(self):
        php = PHP.replace(
            "$key = $this->config->token;",
            "$name = $this->config->username; $pass = $this->getConfigValue('password', null);"
        ).replace(
            "return ['headers' => ['Authorization' => 'Bearer ' . $key]];",
            "$params['auth'] = [$name, $pass]; return $params;"
        ).replace("json_decode(", "simplexml_load_string(")
        result = self.invoke(self.app(php=php), "--json-diagnostics")
        draft = tomllib.loads(result.stdout)
        self.assertEqual(draft["poll"][0]["response"], "xml")
        self.assertEqual(draft["pairs"][0]["path"], "counts/total")
        self.assertEqual(draft["poll"][0]["auth"][-1],
                         {"type": "basic", "username": "username", "password": "password"})

    def test_batch_summary_and_draft_file(self):
        app = self.app()
        self.app("Launcher", enhanced=False)
        self.app("Broken", php="<?php class Broken {")
        summary = json.loads(self.invoke("--batch", self.root, "--summary").stdout)
        self.assertEqual(summary, {"enhanced": 2, "tiers": {"declarative_draft": 1, "manual_review": 1}, "failures": 0})
        draft = self.root / "draft.toml"
        self.assertEqual(self.invoke(app, "--out", draft).stdout, "")
        self.assertEqual(tomllib.loads(draft.read_text())["name"], "Example")

    def test_refuses_symlink_inputs(self):
        app = self.app()
        payload = app / "Example.php"
        payload.unlink()
        payload.symlink_to(app / "app.json")
        result = self.invoke(app, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("must not be a symlink", result.stderr)

    def test_refuses_symlink_app_directory(self):
        app = self.app()
        link = self.root / "Linked"
        link.symlink_to(app, target_is_directory=True)
        result = self.invoke(link, "--json-diagnostics", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("symlink", json.loads(result.stderr)["error"])

    def test_non_regular_files_do_not_block(self):
        app = self.app()
        blade = app / "config.blade.php"
        blade.unlink()
        os.mkfifo(blade)
        result = self.invoke(app, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("config.blade.php must be a regular file", result.stderr)
        meta = app / "app.json"
        meta.unlink()
        os.mkfifo(meta)
        failures = json.loads(self.invoke("--batch", self.root).stdout)["failures"]
        self.assertEqual(failures, [{"class": "Example", "error": "app.json must be a regular file"}])

    def test_oversized_regular_file_is_rejected(self):
        app = self.app()
        with (app / "Example.php").open("wb") as stream:
            stream.truncate(512 * 1024 + 1)
        result = self.invoke(app, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Example.php exceeds", result.stderr)

    def test_deep_json_reports_clean_cli_and_batch_errors(self):
        app = self.app()
        self.app("Healthy")
        (app / "app.json").write_text('{"extra":' + '[' * 30_000 + '0' + ']' * 30_000 + '}')
        result = self.invoke(app, "--json-diagnostics", check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        error = json.loads(result.stderr)["error"]
        self.assertIn("app.json nesting", error)
        batch = json.loads(self.invoke("--batch", self.root).stdout)
        self.assertEqual([report["class"] for report in batch["apps"]], ["Healthy"])
        self.assertEqual(batch["failures"], [{"class": "Example", "error": error}])

    def test_unclosed_blade_delimiters_are_scanned_once(self):
        app = self.app(blade="{{}}{!!!!}" + BLADE + ("{!! {{" * 70_000))
        result = self.invoke(app)
        fields = {field["key"] for field in tomllib.loads(result.stdout)["fields"]}
        self.assertIn("token", fields)
        self.assertIn("mode", fields)

    def test_variable_concatenation_hits_work_and_byte_budgets(self):
        for depth, atom, code in [
            (7, "", "expression_steps_limit"),
            (3, "é" * 2048, "expression_bytes_limit"),
        ]:
            with self.subTest(code=code):
                assignments = f"$part0 = '{atom}';" + "".join(
                    f"$part{i} = $part{i-1} . $part{i-1};" for i in range(1, depth + 1)
                )
                php = PHP.replace("function livestats() {", f"function livestats() {{ {assignments}")
                php = php.replace("'stats'", f"$part{depth}")
                app = self.root / "Example"
                if not app.exists():
                    self.app()
                (app / "Example.php").write_text(php)
                result = self.invoke(app, "--json-diagnostics")
                self.assertNotIn("poll", tomllib.loads(result.stdout))
                report = json.loads(result.stderr)
                self.assertEqual(report["tier"], "manual_review")
                self.assertIn(code, [d["code"] for d in report["diagnostics"] if isinstance(d, dict)])

    def test_batch_ignores_non_app_dot_directories_and_bounds_decoder_trace(self):
        for dot in (".git", ".github", ".agents"):
            (self.root / dot).mkdir()
            (self.root / dot / "marker").write_text("x")
        chain = "$v0 = $res;" + "".join(f"$v{i} = [$v{i-1}, $v{i-1}];" for i in range(1, 14))
        php = PHP.replace("function livestats() {", f"function livestats() {{ {chain}")
        php = php.replace("json_decode($res->getBody())", "json_decode($v13)")
        self.app("Diamond", php=php)
        batch = json.loads(self.invoke("--batch", self.root).stdout)
        self.assertEqual(batch["failures"], [])
        self.assertEqual([report["class"] for report in batch["apps"]], ["Diamond"])

    def test_truncated_decoder_trace_does_not_misassign_step(self):
        # 260 distinct local refs exceed the 256-step trace budget before reaching $res2.
        refs = [f"$n{i}" for i in range(260)]
        setup = (
            "$res1 = parent::execute($this->url('first'));"
            "$res2 = parent::execute($this->url('second'));"
            + "".join(f"$n{i} = 'x';" for i in range(260))
            + f"$mix = [$res1, {', '.join(refs)}, $res2];"
            "$details = json_decode($mix);"
            "$data['count'] = $details->count;"
        )
        php = (
            "<?php namespace App\\SupportedApps\\Truncated;\n"
            "class Truncated extends \\App\\SupportedApps implements \\App\\EnhancedApps {\n"
            "  public function test() { parent::execute($this->url('first')); }\n"
            f"  public function livestats() {{ {setup} }}\n"
            "  public function url($endpoint) { return parent::normaliseurl($this->config->url) . 'api/' . $endpoint; }\n"
            "}\n"
        )
        app = self.app("Truncated", php=php)
        result = self.invoke(app, "--json-diagnostics")
        draft = tomllib.loads(result.stdout)
        report = json.loads(result.stderr)
        self.assertNotIn("pairs", draft)
        self.assertNotIn("step", report["stats"][0])
        self.assertIn("trace_limit", [d["code"] for d in report["diagnostics"] if isinstance(d, dict)])

        # Also preserve truncation when a later branch finds two request IDs.
        deep_chain = "$d12 = 'x';" + "".join(f"$d{i} = $d{i+1};" for i in range(11, -1, -1))
        deep_setup = (
            "$res1 = parent::execute($this->url('first'));"
            "$res2 = parent::execute($this->url('second'));"
            + deep_chain
            + "$mix = [$d0, $res1, $res2];"
            "$details = json_decode($mix);"
            "$data['count'] = $details->count;"
        )
        deep_php = (
            "<?php namespace App\\SupportedApps\\DeepTrunc;\n"
            "class DeepTrunc extends \\App\\SupportedApps implements \\App\\EnhancedApps {\n"
            "  public function test() { parent::execute($this->url('first')); }\n"
            f"  public function livestats() {{ {deep_setup} }}\n"
            "  public function url($endpoint) { return parent::normaliseurl($this->config->url) . 'api/' . $endpoint; }\n"
            "}\n"
        )
        deep_app = self.app("DeepTrunc", php=deep_php)
        deep_result = self.invoke(deep_app, "--json-diagnostics")
        deep_draft = tomllib.loads(deep_result.stdout)
        deep_report = json.loads(deep_result.stderr)
        self.assertNotIn("pairs", deep_draft)
        self.assertNotIn("step", deep_report["stats"][0])
        self.assertIn("trace_limit", [d["code"] for d in deep_report["diagnostics"] if isinstance(d, dict)])


if __name__ == "__main__":
    unittest.main()
