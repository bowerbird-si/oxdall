"""Offline converter tests with only synthetic source files."""

import json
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
                              capture_output=True, text=True, check=check)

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


if __name__ == "__main__":
    unittest.main()
