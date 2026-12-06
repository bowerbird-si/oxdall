#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::validate_import_json;

fuzz_target!(|data: &[u8]| {
    let _ = validate_import_json(data);
});
