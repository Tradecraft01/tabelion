#![no_main]
use libfuzzer_sys::fuzz_target;
use tabelion_core::import::{claude, extract, KeywordLabeler, Source};

fuzz_target!(|data: &[u8]| {
    if let Ok(convs) = claude::parse(data) {
        for c in &convs {
            let _ = extract(c, Source::Claude, &KeywordLabeler);
        }
    }
});
