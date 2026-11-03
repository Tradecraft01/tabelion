#![no_main]
use libfuzzer_sys::fuzz_target;
use tabelion_core::import::{chatgpt, extract, KeywordLabeler, Source};

fuzz_target!(|data: &[u8]| {
    if let Ok(convs) = chatgpt::parse(data) {
        for c in &convs {
            let _ = extract(c, Source::ChatGpt, &KeywordLabeler);
        }
    }
    let _ = chatgpt::parse_memories(data);
});
