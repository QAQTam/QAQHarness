
use qaqh_config_schema::platform::utc8_text_for;

fn old_civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn old_utc8_text(epoch_secs: u64) -> String {
    let secs = epoch_secs + 8 * 3600;
    let days = secs / 86400;
    let day_secs = secs % 86400;
    let hours = day_secs / 3600;
    let minutes = (day_secs % 3600) / 60;
    let (y, m, d) = old_civil_from_days(days as i64);
    format!("UTC+8 {y:04}-{m:02}-{d:02} {hours:02}:{minutes:02}")
}

#[test]
fn chrono_utc8_matches_retired_algorithm_byte_for_byte() {
    let corpus: &[u64] = &[
        0,
        1,
        3600,
        4 * 86400 - 1,
        1_000_000_000,
        1_700_000_000,
        1_709_208_000,
        1_709_294_400,
        1_795_305_600,
        4_107_456_000,
        951_782_400,
        u64::from(u32::MAX),
    ];
    for &secs in corpus {
        assert_eq!(
            utc8_text_for(secs),
            old_utc8_text(secs),
            "epoch_secs={secs}"
        );
    }
}

#[test]
fn chrono_utc8_saturates_instead_of_inventing_now() {

    let saturated = utc8_text_for(u64::MAX);
    assert!(saturated.contains("2621"), "got: {saturated}");
    assert!(!saturated.contains("1970"), "got: {saturated}");
}
