#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| { kube_oxide::fuzzing::parse_manifest(data); });
