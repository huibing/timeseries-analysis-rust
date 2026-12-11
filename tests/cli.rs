//! CLI 端到端测试：以真实进程跑 `tsa`，断言 JSON 契约、错误码与退出码。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_tsa")
}

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    path.to_string_lossy().to_string()
}

fn temp_dir() -> PathBuf {
    // 用 Cargo 的目标目录，避免系统临时目录在受限环境里不可写。
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "tsa-it-{}-{}",
        std::process::id(),
        unique()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {}", self.stdout))
    }

    fn error_code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

fn tsa(args: &[&str]) -> Run {
    let output = Command::new(binary())
        .args(args)
        .output()
        .expect("spawn tsa");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    }
}

// ---------------------------------------------------------------- 基础契约

#[test]
fn errors_emit_a_hint_on_stderr_unless_quiet() {
    let loud = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeeed",
        "--format",
        "table",
    ]);
    assert_eq!(loud.code, 5);
    assert!(
        loud.stderr.contains("E_SIGNAL_NOT_FOUND"),
        "stderr: {}",
        loud.stderr
    );
    assert!(loud.stderr.contains("hint:"), "stderr: {}", loud.stderr);

    let quiet = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeeed",
        "--format",
        "table",
        "--quiet",
    ]);
    assert_eq!(quiet.code, 5);
    assert!(quiet.stderr.is_empty(), "stderr: {}", quiet.stderr);

    // json 输出不额外写 stderr
    let json = tsa(&["read", &fixture("uniform.mf4"), "-s", "VehicleSpeeed"]);
    assert!(json.stderr.is_empty(), "stderr: {}", json.stderr);
}

#[test]
fn help_lists_the_compatible_commands() {
    let run = tsa(&[]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("USAGE"));
    for command in [
        "formats", "inspect", "signals", "describe", "read", "stats", "detect", "schema",
    ] {
        assert!(
            run.stdout.contains(command),
            "help should mention {command}"
        );
    }
}

#[test]
fn version_prints_the_package_version() {
    let run = tsa(&["--version"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout.trim(), "0.1.0");
}

#[test]
fn unknown_command_suggests_a_candidate() {
    let run = tsa(&["inspec", &fixture("uniform.mf4")]);
    assert_eq!(run.code, 2);
    let payload = run.json();
    assert_eq!(payload["ok"], Value::Bool(false));
    assert_eq!(payload["schemaVersion"], "1.0");
    assert_eq!(payload["error"]["code"], "E_USAGE");
    assert!(payload["error"]["hint"]
        .as_str()
        .unwrap_or_default()
        .contains("inspect"));
}

#[test]
fn unknown_option_is_a_usage_error() {
    let run = tsa(&["inspect", &fixture("uniform.mf4"), "--bogus"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

#[test]
fn missing_file_uses_exit_code_three() {
    let run = tsa(&["inspect", "no-such-file.mf4"]);
    assert_eq!(run.code, 3);
    assert_eq!(run.error_code(), "E_FILE_NOT_FOUND");
}

#[test]
fn unsupported_format_uses_exit_code_four() {
    let dir = temp_dir();
    let path = dir.join("data.xyz");
    std::fs::write(&path, "hello").unwrap();
    let run = tsa(&["inspect", &path.to_string_lossy()]);
    assert_eq!(run.code, 4);
    assert_eq!(run.error_code(), "E_UNSUPPORTED_FORMAT");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_mdf4_is_a_parse_error() {
    let run = tsa(&["inspect", &fixture("broken.mf4")]);
    assert_eq!(run.code, 4);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_PARSE");
    assert_eq!(
        payload["error"]["message"],
        "failed to open MDF file: Invalid length ID header (23 bytes, expected 64)"
    );
    assert_eq!(
        payload["error"]["hint"],
        "the file may be corrupt, or use an unsupported compression/feature"
    );
}

#[test]
fn wrong_magic_mdf4_reports_the_header() {
    let run = tsa(&["inspect", &fixture("garbage.mf4")]);
    assert_eq!(run.code, 4);
    assert_eq!(
        run.json()["error"]["message"],
        "failed to open MDF file: Invalid ID header: NOTMDF!!"
    );
}

#[test]
fn empty_file_and_directory_have_distinct_errors() {
    let empty = tsa(&["inspect", &fixture("empty.csv")]);
    assert_eq!(empty.code, 6);
    assert_eq!(empty.error_code(), "E_EMPTY");

    let fixtures_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures");
    let directory = tsa(&["inspect", &fixtures_dir.to_string_lossy()]);
    assert_eq!(directory.code, 3);
    assert_eq!(directory.error_code(), "E_FILE_NOT_FOUND");
}

#[test]
fn missing_signal_reports_candidates() {
    let run = tsa(&["read", &fixture("uniform.mf4"), "-s", "VehicleSpeeed"]);
    assert_eq!(run.code, 5);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_SIGNAL_NOT_FOUND");
    let candidates = payload["error"]["details"]["candidates"]
        .as_array()
        .expect("candidates array");
    assert_eq!(candidates[0], "VehicleSpeed");
}

#[test]
fn ambiguous_signal_lists_matches() {
    let run = tsa(&["read", &fixture("multigroup.mf4"), "-s", "time"]);
    assert_eq!(run.code, 5);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_SIGNAL_AMBIGUOUS");
    let candidates = payload["error"]["details"]["candidates"]
        .as_array()
        .expect("candidates array");
    assert_eq!(candidates.len(), 2);
}

#[test]
fn non_numeric_signal_uses_exit_code_six() {
    let run = tsa(&["stats", &fixture("quoted.csv"), "-s", "Note"]);
    assert_eq!(run.code, 6);
    assert_eq!(run.error_code(), "E_NOT_NUMERIC");
}

#[test]
fn empty_time_window_uses_exit_code_six() {
    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--start",
        "100",
        "--end",
        "200",
    ]);
    assert_eq!(run.code, 6);
    assert_eq!(run.error_code(), "E_EMPTY");
}

#[test]
fn csv_output_format_only_applies_to_read() {
    let run = tsa(&["inspect", &fixture("uniform.mf4"), "--format", "csv"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

// ---------------------------------------------------------------- MDF4 读取

#[test]
fn inspect_reports_counts_and_time_axis() {
    let run = tsa(&["inspect", &fixture("uniform.mf4")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["ok"], Value::Bool(true));
    assert_eq!(payload["command"], "inspect");
    assert_eq!(payload["data"]["file"]["format"], "mdf4");
    assert_eq!(payload["data"]["file"]["formatVersion"], "4.10");
    assert_eq!(payload["data"]["file"]["name"], "uniform.mf4");
    assert_eq!(payload["data"]["counts"]["channels"], 5);
    assert_eq!(payload["data"]["counts"]["signals"], 4);
    assert_eq!(payload["data"]["counts"]["timeChannels"], 1);
    assert_eq!(payload["data"]["counts"]["samples"], 10000);
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["end"], 9.999);
    assert_eq!(payload["data"]["timeAxis"]["unit"], "s");
    assert_eq!(payload["data"]["timeAxis"]["monotonic"], Value::Bool(true));
    assert_eq!(payload["data"]["timeAxis"]["tick"]["regularity"], "uniform");
    assert_eq!(payload["data"]["groups"][0]["timeChannel"], "time");
    assert_eq!(payload["meta"]["file"], "uniform.mf4");
    assert_eq!(payload["meta"]["format"], "mdf4");
    assert!(payload["meta"]["elapsedMs"].is_number());
}

#[test]
fn signals_are_sorted_by_name_and_include_the_master() {
    let run = tsa(&["signals", &fixture("uniform.mf4"), "--no-stats"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["total"], 5);
    let names: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|signal| signal["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "CoolantTemp",
            "GearStatus",
            "time",
            "Torque",
            "VehicleSpeed"
        ]
    );
    let time = &payload["data"]["signals"][2];
    assert_eq!(time["role"], "time");
    assert_eq!(time["unit"], "s");
    assert_eq!(time["path"], "group0.time");
    assert_eq!(time["timeChannel"], "time");
}

#[test]
fn signals_stats_come_from_the_file() {
    let run = tsa(&[
        "signals",
        &fixture("uniform.mf4"),
        "--filter",
        "VehicleSpeed",
    ]);
    let payload = run.json();
    let signal = &payload["data"]["signals"][0];
    assert!((signal["min"].as_f64().unwrap() - 49.90444824056731).abs() < 1e-9);
    assert!((signal["max"].as_f64().unwrap() - 87.48710239533794).abs() < 1e-9);
    assert!((signal["mean"].as_f64().unwrap() - 59.50173750622935).abs() < 1e-9);
}

#[test]
fn read_returns_raw_points_without_decimation() {
    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["total"], 10000);
    assert_eq!(payload["data"]["returned"], 10000);
    assert_eq!(payload["data"]["decimated"], Value::Bool(false));
    assert_eq!(payload["data"]["method"], "none");
    let points = payload["data"]["points"].as_array().unwrap();
    assert_eq!(points[0][0], 0.0);
    assert_eq!(points[0][1], 50.01523585398772);
    assert_eq!(points[9999][0], 9.999);
}

#[test]
fn read_decimates_by_default() {
    let run = tsa(&["read", &fixture("uniform.mf4"), "-s", "VehicleSpeed"]);
    let payload = run.json();
    assert_eq!(payload["data"]["decimated"], Value::Bool(true));
    assert_eq!(payload["data"]["method"], "minmax");
    let returned = payload["data"]["returned"].as_u64().unwrap();
    assert!(returned <= 2000, "returned {returned} > 2000");
    assert_eq!(payload["data"]["total"], 10000);
}

#[test]
fn read_supports_stride_and_lttb() {
    for method in ["stride", "lttb"] {
        let run = tsa(&[
            "read",
            &fixture("uniform.mf4"),
            "-s",
            "VehicleSpeed",
            "--max-points",
            "100",
            "--method",
            method,
        ]);
        assert_eq!(run.code, 0, "{method} failed: {}", run.stdout);
        let payload = run.json();
        assert_eq!(payload["data"]["method"], method);
        assert!(payload["data"]["returned"].as_u64().unwrap() <= 100);
    }
}

#[test]
fn read_can_emit_csv_and_ndjson() {
    let csv = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--max-points",
        "5",
        "--format",
        "csv",
    ]);
    assert_eq!(csv.code, 0);
    let mut lines = csv.stdout.lines();
    assert_eq!(lines.next(), Some("t,value"));
    assert!(lines.count() > 1);

    let ndjson = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--max-points",
        "5",
        "--format",
        "ndjson",
    ]);
    assert_eq!(ndjson.code, 0);
    for line in ndjson.stdout.lines() {
        let value: Value = serde_json::from_str(line).expect("ndjson line");
        assert!(value.is_object());
    }
}

#[test]
fn stats_matches_the_reference_summary() {
    let run = tsa(&["stats", &fixture("uniform.mf4"), "-s", "VehicleSpeed"]);
    let payload = run.json();
    let stats = &payload["data"];
    assert_eq!(stats["count"], 10000);
    assert_eq!(stats["valid"], 10000);
    assert_eq!(stats["nan"], 0);
    assert!((stats["mean"].as_f64().unwrap() - 59.50173750622935).abs() < 1e-9);
    assert!((stats["std"].as_f64().unwrap() - 5.802738193385245).abs() < 1e-9);
    assert_eq!(stats["missing"], 0);
    assert_eq!(payload["data"]["range"]["start"], 0.0);
}

#[test]
fn stats_fft_reports_a_dominant_sine() {
    let dir = temp_dir();
    let path = dir.join("sine.csv");
    let sample_rate = 1024.0;
    let samples = 1024usize;
    let mut text = String::from("time,value\n");
    for i in 0..samples {
        let t = i as f64 / sample_rate;
        let y = 10.0
            + 2.0 * (2.0 * std::f64::consts::PI * 32.0 * t).sin()
            + 0.5 * (2.0 * std::f64::consts::PI * 96.0 * t).sin()
            + 0.25 * (2.0 * std::f64::consts::PI * 160.0 * t).sin();
        text.push_str(&format!("{t},{y}\n"));
    }
    std::fs::write(&path, text).expect("write sine fixture");

    let run = tsa(&[
        "stats",
        path.to_str().unwrap(),
        "-s",
        "value",
        "--fft",
        "--fft-peaks",
        "3",
    ]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let payload = run.json();
    let fft = &payload["data"]["fft"];
    assert_eq!(fft["samples"], 1024);
    assert_eq!(fft["paddedSamples"], 1024);
    assert!((fft["sampleRate"].as_f64().unwrap() - 1024.0).abs() < 1e-9);
    assert!((fft["dominantFrequency"].as_f64().unwrap() - 32.0).abs() < 1e-6);
    assert!((fft["dominantPeriod"].as_f64().unwrap() - 1.0 / 32.0).abs() < 1e-9);
    assert!((fft["dominantAmplitude"].as_f64().unwrap() - 2.0).abs() < 1e-6);
    let peaks = fft["peaks"].as_array().expect("peaks");
    assert_eq!(peaks.len(), 3);
    assert_eq!(peaks[0]["frequency"], 32.0);
    assert_eq!(peaks[0]["bin"], 32);
    assert!(peaks[0]["relativePower"].as_f64().unwrap() > 0.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stats_fft_works_on_expression_input() {
    let run = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "=sin(2*pi*5*t)",
        "--fft",
        "--fft-peaks",
        "1",
    ]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let payload = run.json();
    let fft = &payload["data"]["fft"];
    assert!(fft.is_object());
    assert!((fft["dominantFrequency"].as_f64().unwrap() - 5.0).abs() < 0.1);
    assert_eq!(fft["peaks"].as_array().unwrap().len(), 1);
}

#[test]
fn stats_fft_rejects_a_non_monotonic_time_axis() {
    let run = tsa(&["stats", &fixture("backwards.csv"), "-s", "v", "--fft"]);
    assert_eq!(run.code, 4);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_PARSE");
    assert_eq!(payload["error"]["details"]["kind"], "nonMonotonic");
}

#[test]
fn stats_fft_rejects_too_few_samples() {
    let run = tsa(&["stats", &fixture("single.csv"), "-s", "v", "--fft"]);
    assert_eq!(run.code, 6);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_EMPTY");
    assert_eq!(payload["error"]["details"]["kind"], "tooFewSamples");
}

#[test]
fn stats_fft_validates_the_peak_count() {
    let run = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--fft",
        "--fft-peaks",
        "-1",
    ]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
    assert!(run
        .json()
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .contains("--fft-peaks"));
}

#[test]
fn describe_reports_gaps_and_quality() {
    let run = tsa(&["describe", &fixture("uniform.mf4"), "-s", "VehicleSpeed"]);
    let payload = run.json();
    assert_eq!(payload["data"]["signal"]["name"], "VehicleSpeed");
    assert_eq!(payload["data"]["timeAxis"]["duplicateTimestamps"], 0);
    assert_eq!(payload["data"]["timeAxis"]["gaps"], Value::Array(vec![]));
    assert_eq!(payload["data"]["timeAxis"]["gapsTotal"], 0);
    assert_eq!(payload["data"]["quality"]["nanRatio"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["samples"], 10000);
}

#[test]
fn describe_detects_gaps_in_the_gap_fixture() {
    let run = tsa(&["describe", &fixture("gap.csv"), "-s", "value"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert!(payload["data"]["timeAxis"]["gapsTotal"].as_u64().unwrap() >= 1);
    let gap = &payload["data"]["timeAxis"]["gaps"][0];
    assert!(gap["tStart"].is_number());
    assert!(gap["duration"].as_f64().unwrap() > 0.0);
}

#[test]
fn detect_reports_events_and_summary() {
    let run = tsa(&["detect", &fixture("uniform.mf4"), "-s", "VehicleSpeed"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let events = payload["data"]["events"].as_array().unwrap();
    assert_eq!(
        payload["data"]["summary"]["total"].as_u64().unwrap() as usize,
        events.len()
    );
    assert!(payload["data"]["trend"].is_object());
    for event in events {
        assert!(event["tStart"].is_number());
        assert!(event["type"].is_string());
        assert!(event["score"].is_number());
    }
}

#[test]
fn detect_rejects_unknown_detectors() {
    let run = tsa(&[
        "detect",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--detectors",
        "bogus",
    ]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

#[test]
fn multigroup_paths_are_qualified() {
    let run = tsa(&["read", &fixture("multigroup.mf4"), "-s", "group1.slow"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["path"], "group1.slow");
    assert_eq!(payload["data"]["total"], 50);
}

#[test]
fn case_insensitive_signal_lookup_works() {
    let run = tsa(&["read", &fixture("multigroup.mf4"), "-s", "SLOW"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.json()["data"]["signal"], "slow");
}

#[test]
fn compressed_files_are_readable() {
    let run = tsa(&["inspect", &fixture("compressed.mf4")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert!(payload["data"]["counts"]["samples"].as_u64().unwrap() > 0);
}

#[test]
fn rust_engine_flag_hides_the_format_version() {
    let run = tsa(&["inspect", &fixture("uniform.mf4"), "--engine", "rust"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["formatVersion"], Value::Null);
}

#[test]
fn invalid_engine_is_a_usage_error() {
    let run = tsa(&["inspect", &fixture("uniform.mf4"), "--engine", "bogus"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

// ---------------------------------------------------------------- MDF3 读取

#[test]
fn mdf3_inspect_reports_version_and_counts() {
    let run = tsa(&["inspect", &fixture("basic_330.mdf")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "mdf3");
    assert_eq!(payload["data"]["file"]["formatVersion"], "3.30");
    assert_eq!(payload["data"]["file"]["formatName"], "ASAM MDF3");
    assert_eq!(
        payload["data"]["file"]["startTime"],
        "1980-01-01T00:00:00.000Z"
    );
    assert_eq!(payload["data"]["counts"]["dataGroups"], 1);
    assert_eq!(payload["data"]["counts"]["channelGroups"], 1);
    assert_eq!(payload["data"]["counts"]["channels"], 6);
    assert_eq!(payload["data"]["counts"]["signals"], 5);
    assert_eq!(payload["data"]["counts"]["timeChannels"], 1);
    assert_eq!(payload["data"]["counts"]["samples"], 5);
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["end"], 0.4);
    assert_eq!(payload["data"]["timeAxis"]["unit"], "s");
    assert_eq!(payload["data"]["groups"][0]["name"], Value::Null);
    assert_eq!(payload["data"]["groups"][0]["timeChannel"], "time");
    assert_eq!(payload["meta"]["format"], "mdf3");
}

#[test]
fn mdf3_read_applies_conversions_and_units() {
    let run = tsa(&[
        "read",
        &fixture("basic_330.mdf"),
        "-s",
        "temp",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["unit"], "degC");
    assert_eq!(payload["data"]["total"], 5);
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![20.0, 20.5, 21.0, 21.5, 22.0]);

    // LINEAR 转换：phys = b + a * raw
    let run = tsa(&[
        "read",
        &fixture("basic_330.mdf"),
        "-s",
        "scaled",
        "--method",
        "none",
    ]);
    let payload = run.json();
    assert_eq!(payload["data"]["unit"], "V");
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![-1.0, 0.25, 1.5, 2.75, 4.0]);
}

#[test]
fn mdf3_stats_match_the_samples() {
    let run = tsa(&["stats", &fixture("basic_330.mdf"), "-s", "temp"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["count"], 5);
    assert_eq!(payload["data"]["min"], 20.0);
    assert_eq!(payload["data"]["max"], 22.0);
    assert_eq!(payload["data"]["mean"], 21.0);
}

#[test]
fn mdf3_multiple_data_groups_are_qualified() {
    let run = tsa(&["inspect", &fixture("multidg_330.mdf")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["counts"]["dataGroups"], 3);
    assert_eq!(payload["data"]["counts"]["channelGroups"], 3);
    assert_eq!(payload["data"]["counts"]["channels"], 6);
    assert_eq!(payload["data"]["counts"]["signals"], 3);
    assert_eq!(payload["data"]["counts"]["timeChannels"], 3);
    assert_eq!(payload["data"]["counts"]["samples"], 6);

    let run = tsa(&[
        "read",
        &fixture("multidg_330.mdf"),
        "-s",
        "group1.slow",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["path"], "group1.slow");
    assert_eq!(payload["data"]["total"], 2);
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![0.0, 1.0]);
}

#[test]
fn mdf3_30_header_has_no_absolute_start_time() {
    let run = tsa(&["inspect", &fixture("header_300.mdf")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "mdf3");
    assert_eq!(payload["data"]["file"]["formatVersion"], "3.00");
    assert_eq!(payload["data"]["file"]["startTime"], Value::Null);
    let names: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|signal| signal.as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["value", "flag"]);
}

#[test]
fn mdf3_text_conversion_channels_are_not_numeric() {
    let run = tsa(&["signals", &fixture("basic_330.mdf"), "--filter", "state"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let signal = &payload["data"]["signals"][0];
    assert_eq!(signal["name"], "state");
    assert_eq!(signal["numeric"], Value::Bool(false));
    // dtype 仍按 numberType 规则（位宽 <= 53 的整数是 float64）
    assert_eq!(signal["dtype"], "float64");

    let run = tsa(&["stats", &fixture("basic_330.mdf"), "-s", "state"]);
    assert_eq!(run.code, 6);
    assert_eq!(run.error_code(), "E_NOT_NUMERIC");
}

#[test]
fn mdf3_dtype_follows_the_number_type() {
    let run = tsa(&["signals", &fixture("types_330.mdf"), "--no-stats"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let signal = |name: &str| {
        payload["data"]["signals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|signal| signal["name"] == name)
            .unwrap_or_else(|| panic!("missing signal {name}"))
            .clone()
    };
    assert_eq!(signal("u8")["dtype"], "float64");
    assert_eq!(signal("u32")["dtype"], "float64");
    assert_eq!(signal("u64")["dtype"], "uint64");
    assert_eq!(signal("i64")["dtype"], "int64");
    assert_eq!(signal("f32")["dtype"], "float64");
    assert_eq!(signal("str")["numeric"], Value::Bool(false));
    assert_eq!(signal("bytes")["numeric"], Value::Bool(false));

    let run = tsa(&[
        "read",
        &fixture("types_330.mdf"),
        "-s",
        "u64",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![0.0, 1.0, 1099511627776.0, 9007199254740992.0]);
}

#[test]
fn mdf3_bitfields_are_decoded() {
    for (signal, expected) in [
        ("flag_a", vec![1.0, 0.0, 1.0, 0.0]),
        ("flag_b", vec![5.0, 2.0, 7.0, 1.0]),
        ("nibble", vec![10.0, 5.0, 15.0, 0.0]),
        ("u12", vec![291.0, 4095.0, 0.0, 2748.0]),
        ("i4", vec![-1.0, 7.0, -8.0, 0.0]),
        ("be_u16", vec![4660.0, 65535.0, 1.0, 32768.0]),
    ] {
        let run = tsa(&[
            "read",
            &fixture("bitfields_330.mdf"),
            "-s",
            signal,
            "--method",
            "none",
        ]);
        assert_eq!(run.code, 0, "{signal}: {}", run.stdout);
        let payload = run.json();
        let values: Vec<f64> = payload["data"]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| point[1].as_f64().unwrap())
            .collect();
        assert_eq!(values, expected, "{signal}");
    }
}

#[test]
fn mdf3_unsorted_data_groups_use_record_ids() {
    let run = tsa(&["inspect", &fixture("unsorted_330.mdf")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["counts"]["dataGroups"], 1);
    assert_eq!(payload["data"]["counts"]["channelGroups"], 2);

    let run = tsa(&[
        "read",
        &fixture("unsorted_330.mdf"),
        "-s",
        "a_u16",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![10.0, 20.0, 30.0]);

    let run = tsa(&[
        "read",
        &fixture("unsorted_330.mdf"),
        "-s",
        "b_f32",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![1.5, 2.5]);
}

#[test]
fn mdf3_magic_bytes_beat_a_misleading_extension() {
    let dir = temp_dir();
    let path = dir.join("liar.csv");
    std::fs::copy(fixture("basic_330.mdf"), &path).expect("copy fixture");
    let run = tsa(&["inspect", &path.to_string_lossy()]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "mdf3");
    assert_eq!(payload["data"]["file"]["formatName"], "ASAM MDF3");
    assert_eq!(payload["data"]["counts"]["signals"], 5);
}

#[test]
fn mdf3_unsupported_version_is_rejected() {
    let dir = temp_dir();
    let path = dir.join("mdf340.mdf");
    let mut bytes = std::fs::read(fixture("basic_330.mdf")).expect("read fixture");
    bytes[8..16].copy_from_slice(b"3.40    ");
    bytes[28..30].copy_from_slice(&340u16.to_le_bytes());
    std::fs::write(&path, &bytes).expect("write fixture");
    let run = tsa(&["inspect", &path.to_string_lossy()]);
    assert_eq!(run.code, 4);
    assert_eq!(run.error_code(), "E_UNSUPPORTED_FORMAT");
    assert!(
        run.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("3.40"),
        "{}",
        run.stdout
    );
}

#[test]
fn write_converts_mdf3_to_mdf4() {
    let dir = temp_dir();
    let out = dir.join("from-mdf3.mf4");
    let run = tsa(&[
        "write",
        &fixture("basic_330.mdf"),
        &out.to_string_lossy(),
        "-s",
        "temp",
        "--compression",
        "0",
    ]);
    assert_eq!(run.code, 0, "{}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "mdf3");
    assert_eq!(payload["data"]["output"]["format"], "mdf4");

    let run = tsa(&[
        "read",
        &out.to_string_lossy(),
        "-s",
        "temp",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let values: Vec<f64> = payload["data"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point[1].as_f64().unwrap())
        .collect();
    assert_eq!(values, vec![20.0, 20.5, 21.0, 21.5, 22.0]);
}

// ---------------------------------------------------------------- CSV

#[test]
fn csv_detects_delimiter_units_and_text_columns() {
    let run = tsa(&["inspect", &fixture("quoted.csv")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "csv");
    let names: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|signal| signal.as_str().unwrap())
        .collect();
    assert!(names.contains(&"Engine Speed"));
    assert!(names.contains(&"Coolant Temp"));
    assert!(names.contains(&"Note"));
    let run = tsa(&["signals", &fixture("quoted.csv"), "--no-stats"]);
    let payload = run.json();
    let signals = payload["data"]["signals"].as_array().unwrap();
    let speed = signals
        .iter()
        .find(|signal| signal["name"] == "Engine Speed")
        .expect("Engine Speed");
    assert_eq!(speed["unit"], "rpm");
    assert_eq!(speed["dtype"], "int64");
    let note = signals
        .iter()
        .find(|signal| signal["name"] == "Note")
        .expect("Note");
    assert_eq!(note["numeric"], Value::Bool(false));
}

#[test]
fn csv_without_header_uses_generated_names() {
    let run = tsa(&["inspect", &fixture("noheader.csv"), "--no-header"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let signals: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|signal| signal.as_str().unwrap())
        .collect();
    assert_eq!(signals, vec!["col1", "col2"]);
}

#[test]
fn csv_time_unit_is_scaled_to_seconds() {
    let run = tsa(&["describe", &fixture("millis.csv"), "-s", "signal"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["timeAxis"]["unit"], "s");
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert!((payload["data"]["timeAxis"]["end"].as_f64().unwrap() - 0.99).abs() < 1e-9);
}

#[test]
fn csv_time_column_option_is_validated() {
    let run = tsa(&["inspect", &fixture("quoted.csv"), "--time-column", "nope"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

#[test]
fn csv_time_column_can_be_forced() {
    let run = tsa(&[
        "inspect",
        &fixture("quoted.csv"),
        "--time-column",
        "timestamp",
    ]);
    assert_eq!(run.code, 0);
    assert_eq!(run.json()["data"]["file"]["format"], "csv");
}

#[test]
fn csv_delimiter_option_is_honored() {
    let run = tsa(&[
        "signals",
        &fixture("quoted.csv"),
        "--delimiter",
        ";",
        "--no-stats",
    ]);
    assert_eq!(run.code, 0);
    assert!(run.json()["data"]["total"].as_u64().unwrap() >= 4);
}

// ---------------------------------------------------------------- 输出与写文件

#[test]
fn out_option_writes_the_envelope_to_a_file() {
    let dir = temp_dir();
    let target = dir.join("out.json");
    let run = tsa(&[
        "inspect",
        &fixture("uniform.mf4"),
        "--out",
        &target.to_string_lossy(),
    ]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.is_empty(), "stdout should stay empty");
    let text = std::fs::read_to_string(&target).unwrap();
    let payload: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(payload["command"], "inspect");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schema_describes_commands_and_extensions() {
    let run = tsa(&["schema"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let commands: Vec<&str> = payload["data"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        commands,
        vec!["formats", "inspect", "signals", "describe", "read", "stats", "detect", "schema"]
    );
    let extensions: Vec<&str> = payload["data"]["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    assert_eq!(extensions, vec!["write", "expr"]);
    assert!(payload["data"]["errorCodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["code"] == "E_SIGNAL_AMBIGUOUS"));
}

#[test]
fn formats_lists_the_registered_adapters() {
    let run = tsa(&["formats"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let ids: Vec<&str> = payload["data"]["formats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|format| format["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["mdf4", "mdf4-rust", "mdf3", "csv"]);
}

#[test]
fn table_output_is_human_readable() {
    let run = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--format",
        "table",
    ]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("VehicleSpeed"));
    assert!(run.stdout.contains("mean"));
}

// ---------------------------------------------------------------- 边界情况

#[test]
fn csv_handles_embedded_newlines_quotes_and_trailing_empty_fields() {
    let run = tsa(&["inspect", &fixture("tricky.csv")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["counts"]["samples"], 3);
    assert_eq!(payload["data"]["counts"]["channels"], 3);
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["end"], 0.2);

    let run = tsa(&[
        "read",
        &fixture("tricky.csv"),
        "-s",
        "v",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["total"], 3);
    // 最后一行的第三个字段为空 → NaN → JSON null
    assert_eq!(payload["data"]["points"][2][1], Value::Null);
    assert_eq!(payload["data"]["points"][1][1], 2.0);

    let note = tsa(&["read", &fixture("tricky.csv"), "-s", "note"]);
    assert_eq!(note.code, 6);
    assert_eq!(note.error_code(), "E_NOT_NUMERIC");
}

#[test]
fn nan_cells_are_counted_and_serialized_as_null() {
    let run = tsa(&["stats", &fixture("nan.csv"), "-s", "v"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["count"], 5);
    assert_eq!(payload["data"]["valid"], 3);
    assert_eq!(payload["data"]["nan"], 2);
    assert_eq!(payload["data"]["min"], 1.0);
    assert_eq!(payload["data"]["max"], 5.0);

    let run = tsa(&[
        "read",
        &fixture("nan.csv"),
        "-s",
        "v",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    let payload = run.json();
    let points = payload["data"]["points"].as_array().unwrap();
    assert_eq!(points[1][1], Value::Null);
    assert_eq!(points[3][1], Value::Null);
}

#[test]
fn tsv_is_detected_as_csv_with_tab_delimiter() {
    let run = tsa(&["inspect", &fixture("tab.tsv")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "csv");
    assert_eq!(payload["data"]["counts"]["samples"], 3);
    assert_eq!(payload["data"]["signals"][0], "value");
    assert_eq!(payload["data"]["groups"][0]["timeChannel"], "time");
}

#[test]
fn magic_bytes_beat_a_misleading_extension() {
    // 内容其实是 MDF4，但扩展名是 .csv
    let run = tsa(&["inspect", &fixture("liar.csv")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["file"]["format"], "mdf4");
    assert_eq!(payload["data"]["file"]["formatName"], "ASAM MDF4");
    assert_eq!(payload["data"]["counts"]["signals"], 4);
}

#[test]
fn absolute_flag_appends_iso_bounds() {
    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--absolute",
        "--max-points",
        "2",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["startIso"], "2026-01-02T03:04:05.000Z");
    assert_eq!(payload["data"]["endIso"], "2026-01-02T03:04:14.999Z");
}

#[test]
fn detect_truncates_events_but_keeps_the_summary_total() {
    let run = tsa(&[
        "detect",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--max-events",
        "1",
    ]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["data"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(payload["data"]["summary"]["total"], 2);
    assert_eq!(payload["data"]["truncated"], Value::Bool(true));
    assert_eq!(payload["data"]["params"]["maxEvents"], 1);
}

#[test]
fn inspect_signals_flag_skips_the_50_name_truncation() {
    let run = tsa(&["inspect", &fixture("uniform.mf4"), "--signals"]);
    let payload = run.json();
    assert_eq!(payload["data"]["signalsTotal"], 4);
    assert_eq!(payload["data"]["signals"].as_array().unwrap().len(), 4);
    assert_eq!(payload["data"]["signalsTruncated"], Value::Bool(false));
}

#[test]
fn schema_table_output_renders_instead_of_crashing() {
    // TS 版在这里会抛 TypeError（E_INTERNAL / exit 1），Rust 版有意改为正常渲染。
    let run = tsa(&["schema", "--format", "table"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("name"), "stdout: {}", run.stdout);
    assert!(run.stdout.contains("extensions"), "stdout: {}", run.stdout);
}

#[test]
fn channel_names_with_unicode_quotes_and_backslashes_round_trip() {
    // weird.csv 用 CRLF 行尾，通道名包含非 ASCII、双引号和反斜杠
    let run = tsa(&["signals", &fixture("weird.csv")]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let names: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["back\\slash", "q\"uote", "t", "Δ pressure"],
        "unexpected channel names: {names:?}"
    );

    let run = tsa(&["stats", &fixture("weird.csv"), "-s", "q\"uote"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.json()["data"]["min"], 2.0);

    let run = tsa(&["read", &fixture("weird.csv"), "-s", "Δ pressure"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.json()["data"]["unit"], "bar");
}

#[test]
fn degenerate_csv_inputs_are_handled() {
    let header_only = tsa(&["inspect", &fixture("headeronly.csv")]);
    assert_eq!(header_only.code, 6);
    assert_eq!(header_only.error_code(), "E_EMPTY");
    assert!(header_only.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no data rows"));

    let single = tsa(&["stats", &fixture("single.csv"), "-s", "v"]);
    assert_eq!(single.code, 0);
    let payload = single.json();
    assert_eq!(payload["data"]["count"], 1);
    assert_eq!(payload["data"]["std"], 0.0);
    assert_eq!(payload["data"]["slope"], Value::Null);
    assert_eq!(payload["data"]["integral"], Value::Null);

    let backwards = tsa(&["inspect", &fixture("backwards.csv")]);
    assert_eq!(backwards.code, 0);
    let payload = backwards.json();
    assert_eq!(payload["data"]["timeAxis"]["monotonic"], Value::Bool(false));
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["end"], 0.3);
}

// ---------------------------------------------------------------- MDF4 写入

#[test]
fn write_round_trips_a_signal_through_mdf4() {
    let dir = temp_dir();
    let target = dir.join("out.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "--signal",
        "VehicleSpeed",
        "--compression",
        "6",
    ]);
    assert_eq!(run.code, 0, "write failed: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["command"], "write");
    assert_eq!(payload["data"]["output"]["format"], "mdf4");
    assert_eq!(payload["data"]["output"]["samples"], 10000);
    assert_eq!(payload["data"]["output"]["compression"], 6);
    assert_eq!(payload["data"]["decimated"], Value::Bool(false));
    assert!(target.exists());

    let inspect = tsa(&["inspect", &target.to_string_lossy()]);
    assert_eq!(inspect.code, 0);
    let payload = inspect.json();
    assert_eq!(payload["data"]["counts"]["signals"], 1);
    assert_eq!(payload["data"]["counts"]["samples"], 10000);
    assert_eq!(payload["data"]["timeAxis"]["start"], 0.0);
    assert_eq!(payload["data"]["timeAxis"]["end"], 9.999);

    let source = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    let written = tsa(&[
        "read",
        &target.to_string_lossy(),
        "-s",
        "VehicleSpeed",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    let source = source.json();
    let written = written.json();
    assert_eq!(source["data"]["points"], written["data"]["points"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_can_convert_csv_and_decimate() {
    let dir = temp_dir();
    let target = dir.join("csv.mf4");
    let run = tsa(&[
        "write",
        &fixture("quoted.csv"),
        &target.to_string_lossy(),
        "--max-points",
        "50",
        "--group",
        "converted",
    ]);
    assert_eq!(run.code, 0, "write failed: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["decimated"], Value::Bool(true));
    assert_eq!(payload["data"]["method"], "stride");
    let samples = payload["data"]["output"]["samples"].as_u64().unwrap();
    assert!(samples <= 50, "samples {samples} > 50");
    let channels = payload["data"]["output"]["channels"].as_array().unwrap();
    assert!(channels.len() >= 2);

    let inspect = tsa(&["inspect", &target.to_string_lossy()]);
    let payload = inspect.json();
    assert_eq!(payload["data"]["groups"][0]["name"], "converted");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_requires_an_output_path() {
    let run = tsa(&["write", &fixture("uniform.mf4")]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
}

#[test]
fn write_accepts_multiple_signals_into_one_file() {
    let dir = temp_dir();
    let target = dir.join("multi.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "-s",
        "VehicleSpeed",
        "-s",
        "Torque",
        "-s",
        "CoolantTemp * 2",
    ]);
    assert_eq!(run.code, 0, "write failed: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["output"]["aligned"], Value::Bool(false));
    assert_eq!(payload["data"]["output"]["align"], "strict");
    assert_eq!(payload["data"]["output"]["samples"], 10000);
    let channels = payload["data"]["output"]["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 3);
    assert_eq!(channels[0]["name"], "VehicleSpeed");
    assert_eq!(channels[1]["name"], "Torque");
    assert_eq!(channels[2]["name"], "CoolantTemp * 2");
    assert!(channels
        .iter()
        .all(|channel| channel["interpolated"] == Value::Bool(false)));
    // 只有一个表达式时元信息仍在顶层，保持旧输出。
    assert_eq!(payload["data"]["expression"], "CoolantTemp * 2");

    let inspect = tsa(&["inspect", &target.to_string_lossy()]);
    assert_eq!(inspect.code, 0);
    let payload = inspect.json();
    assert_eq!(payload["data"]["counts"]["signals"], 3);
    assert_eq!(payload["data"]["counts"]["samples"], 10000);

    let names: Vec<&str> = payload["data"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["VehicleSpeed", "Torque", "CoolantTemp * 2"]);

    let read = tsa(&[
        "read",
        &target.to_string_lossy(),
        "-s",
        "CoolantTemp * 2",
        "--max-points",
        "3",
    ]);
    assert_eq!(read.code, 0, "read back failed: {}", read.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_rejects_the_same_signal_twice() {
    let dir = temp_dir();
    let target = dir.join("dup.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "-s",
        "Torque",
        "-s",
        "Torque",
    ]);
    assert_eq!(run.code, 2);
    let payload = run.json();
    assert_eq!(payload["error"]["code"], "E_USAGE");
    assert_eq!(payload["error"]["details"]["kind"], "duplicateSignal");
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_rejects_a_channel_named_like_the_master() {
    let dir = temp_dir();
    let target = dir.join("time.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "-s",
        "time",
        "-s",
        "VehicleSpeed",
    ]);
    assert_eq!(run.code, 2);
    assert_eq!(run.error_code(), "E_USAGE");
    assert!(run.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("master time channel"));
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_multiple_signals_needs_align_union_for_mixed_axes() {
    let dir = temp_dir();
    let target = dir.join("mixed.mf4");
    let strict = tsa(&[
        "write",
        &fixture("multigroup.mf4"),
        &target.to_string_lossy(),
        "-s",
        "fast",
        "-s",
        "slow",
    ]);
    assert_eq!(strict.code, 4);
    let payload = strict.json();
    assert_eq!(payload["error"]["code"], "E_PARSE");
    assert_eq!(payload["error"]["details"]["kind"], "timeAxisMismatch");
    assert!(!target.exists());

    let union = tsa(&[
        "write",
        &fixture("multigroup.mf4"),
        &target.to_string_lossy(),
        "-s",
        "fast",
        "-s",
        "slow",
        "--align",
        "union",
    ]);
    assert_eq!(union.code, 0, "write failed: {}", union.stdout);
    let payload = union.json();
    assert_eq!(payload["data"]["output"]["aligned"], Value::Bool(true));
    assert_eq!(payload["data"]["output"]["align"], "union");
    // 5000 个 fast 时间戳 + slow 的 10 个额外时间戳（4.91..4.9 之外的 4.91..4.999 已含在 fast 里）。
    let samples = payload["data"]["output"]["samples"].as_u64().unwrap();
    assert!(samples >= 5000, "samples {samples}");
    let channels = payload["data"]["output"]["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 2);
    assert!(channels
        .iter()
        .all(|channel| channel["interpolated"] == Value::Bool(true)));

    // slow 在 4.9 之后没有样本，并集栅格上写 NaN，读回为 null。
    let read = tsa(&[
        "read",
        &target.to_string_lossy(),
        "-s",
        "slow",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(read.code, 0, "read back failed: {}", read.stdout);
    let payload = read.json();
    let points = payload["data"]["points"].as_array().unwrap();
    assert_eq!(points.first().unwrap()[1], 0.0);
    assert!(points.iter().any(|point| point[1] == Value::Null));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 信号表达式

#[test]
fn expression_stats_reports_sources_and_grid() {
    let run = tsa(&["stats", &fixture("uniform.mf4"), "-s", "VehicleSpeed * 3.6"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["signal"], "VehicleSpeed * 3.6");
    assert_eq!(payload["data"]["path"], "VehicleSpeed * 3.6");
    assert_eq!(payload["data"]["unit"], "km/h");
    assert_eq!(payload["data"]["expression"], "VehicleSpeed * 3.6");
    assert_eq!(payload["data"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(payload["data"]["sources"][0]["name"], "VehicleSpeed");
    assert_eq!(payload["data"]["grid"]["mode"], "signal");
    assert_eq!(payload["data"]["grid"]["samples"], 10000);
    let mean = payload["data"]["mean"].as_f64().unwrap();
    assert!((mean - 214.2062550224259).abs() < 1e-9, "mean {mean}");
}

#[test]
fn expression_union_grid_interpolates_sparse_signals() {
    let run = tsa(&["stats", &fixture("multigroup.mf4"), "-s", "fast - slow"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["grid"]["mode"], "union");
    assert_eq!(payload["data"]["grid"]["samples"], 5010);
    assert_eq!(payload["data"]["grid"]["interpolated"], Value::Bool(true));
    assert_eq!(payload["data"]["sources"].as_array().unwrap().len(), 2);
    assert_eq!(payload["data"]["unit"], Value::Null);
}

#[test]
fn expression_time_only_uses_the_primary_grid() {
    let run = tsa(&["stats", &fixture("uniform.mf4"), "-s", "=t"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["signal"], "t");
    assert_eq!(payload["data"]["grid"]["mode"], "primary");
    assert_eq!(payload["data"]["sources"].as_array().unwrap().len(), 0);
    assert_eq!(payload["data"]["first"], 0.0);
    assert_eq!(payload["data"]["last"], 9.999);
}

#[test]
fn expression_discrete_calculus_matches_the_definition() {
    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "diff(VehicleSpeed)",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["points"][0][1], Value::Null);
    let first_diff = payload["data"]["points"][1][1].as_f64().unwrap();
    assert!(first_diff.is_finite());

    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-s",
        "integral(VehicleSpeed)",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["unit"], "km/h*s");
    assert_eq!(payload["data"]["points"][0][1], 0.0);
    assert!(payload["data"]["points"][1][1]
        .as_f64()
        .unwrap()
        .is_finite());
}

#[test]
fn expression_quoted_names_and_force_mode_work() {
    let run = tsa(&[
        "stats",
        &fixture("quoted.csv"),
        "-s",
        "sig(\"Engine Speed\") * 2",
    ]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["sources"][0]["name"], "Engine Speed");
    assert_eq!(payload["data"]["unit"], "rpm");

    let run = tsa(&["stats", &fixture("uniform.mf4"), "-s", "=VehicleSpeed"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["expression"], "VehicleSpeed");
    assert_eq!(payload["data"]["sources"][0]["name"], "VehicleSpeed");
}

#[test]
fn expression_errors_include_kind_and_location() {
    let syntax = tsa(&["stats", &fixture("uniform.mf4"), "-s", "VehicleSpeed +"]);
    assert_eq!(syntax.code, 2);
    let payload = syntax.json();
    assert_eq!(payload["error"]["code"], "E_USAGE");
    assert_eq!(payload["error"]["details"]["kind"], "syntax");
    assert_eq!(payload["error"]["details"]["column"], 15);
    assert!(payload["error"]["details"]["caret"]
        .as_str()
        .unwrap()
        .contains('^'));

    let function = tsa(&["stats", &fixture("uniform.mf4"), "-s", "sinn(VehicleSpeed)"]);
    assert_eq!(function.code, 2);
    let payload = function.json();
    assert_eq!(payload["error"]["details"]["kind"], "unknownFunction");
    assert!(payload["error"]["details"]["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item == "sin"));

    let name = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed + NoSuch",
    ]);
    assert_eq!(name.code, 5);
    let payload = name.json();
    assert_eq!(payload["error"]["code"], "E_SIGNAL_NOT_FOUND");
    assert_eq!(payload["error"]["details"]["kind"], "unknownName");
    assert_eq!(payload["error"]["details"]["column"], 16);
    assert!(!payload["error"]["details"]["candidates"]
        .as_array()
        .unwrap()
        .is_empty());

    let non_numeric = tsa(&["stats", &fixture("quoted.csv"), "-s", "Note * 2"]);
    assert_eq!(non_numeric.code, 6);
    assert_eq!(non_numeric.error_code(), "E_NOT_NUMERIC");

    let non_monotonic = tsa(&["stats", &fixture("backwards.csv"), "-s", "=v"]);
    assert_eq!(non_monotonic.code, 4);
    let payload = non_monotonic.json();
    assert_eq!(payload["error"]["code"], "E_PARSE");
    assert_eq!(payload["error"]["details"]["kind"], "nonMonotonic");

    let duplicate = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "-s",
        "CoolantTemp",
    ]);
    assert_eq!(duplicate.code, 2);
    let payload = duplicate.json();
    assert_eq!(payload["error"]["details"]["kind"], "duplicateSignal");

    let empty = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "=t",
        "--start",
        "100",
        "--end",
        "200",
    ]);
    assert_eq!(empty.code, 6);
    let payload = empty.json();
    assert_eq!(payload["error"]["code"], "E_EMPTY");
    assert_eq!(payload["error"]["details"]["kind"], "emptyWindow");
}

#[test]
fn expr_command_documents_the_grammar() {
    let run = tsa(&["expr"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert_eq!(payload["command"], "expr");
    assert!(payload["data"]["grammar"]
        .as_str()
        .unwrap()
        .contains("expr :="));
    let functions: Vec<&str> = payload["data"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(functions.contains(&"sin"));
    assert!(functions.contains(&"deriv"));
    assert!(functions.contains(&"integral"));
    assert!(functions.contains(&"movmean"));
}

#[test]
fn write_expression_round_trips_and_preserves_metadata() {
    let dir = temp_dir();
    let target = dir.join("expr.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "--signal",
        "VehicleSpeed * 3.6",
    ]);
    assert_eq!(run.code, 0, "write failed: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["expression"], "VehicleSpeed * 3.6");
    assert_eq!(
        payload["data"]["output"]["channels"][0]["name"],
        "VehicleSpeed * 3.6"
    );
    assert_eq!(payload["data"]["sources"][0]["name"], "VehicleSpeed");

    let inspect = tsa(&["inspect", &target.to_string_lossy()]);
    assert_eq!(inspect.code, 0);
    assert_eq!(inspect.json()["data"]["counts"]["signals"], 1);

    let read = tsa(&[
        "read",
        &target.to_string_lossy(),
        "-s",
        "VehicleSpeed * 3.6",
        "--max-points",
        "3",
    ]);
    assert_eq!(read.code, 0, "stdout: {}", read.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 逻辑表达式

#[test]
fn logic_stats_reports_a_boolean_series() {
    let run = tsa(&["stats", &fixture("uniform.mf4"), "-l", "VehicleSpeed > 60"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["signal"], "VehicleSpeed > 60");
    assert_eq!(payload["data"]["logic"], Value::Bool(true));
    assert_eq!(payload["data"]["unit"], Value::Null);
    assert_eq!(payload["data"]["min"], 0.0);
    assert_eq!(payload["data"]["max"], 1.0);
    assert_eq!(payload["data"]["sources"][0]["name"], "VehicleSpeed");
    assert_eq!(payload["data"]["grid"]["mode"], "signal");
}

#[test]
fn logic_supports_if_and_math_functions() {
    let run = tsa(&[
        "read",
        &fixture("uniform.mf4"),
        "-l",
        "IF(VehicleSpeed > 60, VehicleSpeed * 2, 0)",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["logic"], Value::Bool(true));
    assert_eq!(payload["data"]["unit"], "km/h");
    let points = payload["data"]["points"].as_array().unwrap();
    assert_eq!(points[0][1], 0.0);
    for point in points {
        let value = point[1].as_f64().unwrap();
        assert!(value == 0.0 || value > 120.0, "unexpected value {value}");
    }
}

#[test]
fn logic_time_only_uses_the_primary_grid() {
    let run = tsa(&["stats", &fixture("uniform.mf4"), "-l", "IF(t > 5, 1, 0)"]);
    assert_eq!(run.code, 0, "stdout: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["logic"], Value::Bool(true));
    assert_eq!(payload["data"]["grid"]["mode"], "primary");
    assert!(payload["data"]["sources"].as_array().unwrap().is_empty());
    assert_eq!(payload["data"]["mean"], 0.4999);
}

#[test]
fn logic_rejects_signal_together_and_duplicates() {
    let both = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-s",
        "VehicleSpeed",
        "-l",
        "VehicleSpeed > 0",
    ]);
    assert_eq!(both.code, 2);
    assert_eq!(both.error_code(), "E_USAGE");
    assert!(both.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--signal"));

    let duplicate = tsa(&[
        "stats",
        &fixture("uniform.mf4"),
        "-l",
        "VehicleSpeed > 0",
        "-l",
        "VehicleSpeed > 1",
    ]);
    assert_eq!(duplicate.code, 2);
    assert_eq!(
        duplicate.json()["error"]["details"]["kind"],
        "duplicateLogic"
    );
}

#[test]
fn logic_errors_include_kind_and_location() {
    let syntax = tsa(&["stats", &fixture("uniform.mf4"), "-l", "VehicleSpeed >"]);
    assert_eq!(syntax.code, 2);
    let payload = syntax.json();
    assert_eq!(payload["error"]["code"], "E_USAGE");
    assert_eq!(payload["error"]["details"]["kind"], "syntax");
    assert_eq!(payload["error"]["details"]["dialect"], "logic");
    assert!(payload["error"]["details"]["syntax"]
        .as_str()
        .unwrap()
        .starts_with("logic :="));

    let chained = tsa(&["stats", &fixture("uniform.mf4"), "-l", "1 < 2 < 3"]);
    assert_eq!(chained.code, 2);
    assert!(chained.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("chained"));

    let name = tsa(&["stats", &fixture("uniform.mf4"), "-l", "NoSuch > 0"]);
    assert_eq!(name.code, 5);
    assert_eq!(name.error_code(), "E_SIGNAL_NOT_FOUND");
    assert_eq!(name.json()["error"]["details"]["kind"], "unknownName");

    let empty = tsa(&["stats", &fixture("uniform.mf4"), "-l", ""]);
    assert_eq!(empty.code, 2);
    assert!(empty.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--logic"));
}

#[test]
fn logic_write_round_trips() {
    let dir = temp_dir();
    let target = dir.join("logic.mf4");
    let run = tsa(&[
        "write",
        &fixture("uniform.mf4"),
        &target.to_string_lossy(),
        "-l",
        "IF(VehicleSpeed > 60, 1, 0)",
    ]);
    assert_eq!(run.code, 0, "write failed: {}", run.stdout);
    let payload = run.json();
    assert_eq!(payload["data"]["logic"], Value::Bool(true));
    assert_eq!(payload["data"]["expression"], "IF(VehicleSpeed > 60, 1, 0)");
    assert_eq!(
        payload["data"]["output"]["channels"][0]["name"],
        "IF(VehicleSpeed > 60, 1, 0)"
    );
    assert!(target.exists());

    let read = tsa(&[
        "read",
        &target.to_string_lossy(),
        "-s",
        "IF(VehicleSpeed > 60, 1, 0)",
        "--max-points",
        "0",
        "--method",
        "none",
    ]);
    assert_eq!(read.code, 0, "stdout: {}", read.stdout);
    let points = read.json()["data"]["points"].clone();
    let points = points.as_array().unwrap();
    assert!(points.iter().all(|point| {
        let value = point[1].as_f64().unwrap();
        value == 0.0 || value == 1.0
    }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn expr_command_documents_logic_syntax() {
    let run = tsa(&["expr"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    assert!(payload["data"]["logicGrammar"]
        .as_str()
        .unwrap()
        .contains("logic :="));
    let logic_functions: Vec<&str> = payload["data"]["logic"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(logic_functions.contains(&"if"));
    assert!(logic_functions.contains(&"and"));
    assert!(logic_functions.contains(&"or"));
    assert!(logic_functions.contains(&"not"));
    assert_eq!(
        payload["data"]["logic"]["semantics"]["truthiness"],
        "非 0 且非 NaN 为真；0 与 NaN 为假"
    );
}

#[test]
fn fft_options_stay_out_of_compatible_schema_commands() {
    let run = tsa(&["schema"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let commands = payload["data"]["commands"].as_array().unwrap();
    let stats = commands
        .iter()
        .find(|command| command["name"] == "stats")
        .expect("stats command");
    for name in ["fft", "fft-window", "fft-detrend", "fft-peaks"] {
        assert!(
            stats["options"]
                .as_array()
                .unwrap()
                .iter()
                .all(|option| option["name"] != name),
            "{name} must stay out of schema"
        );
    }
    assert_eq!(
        stats["examples"],
        serde_json::json!(["tsa stats run.mf4 -s CoolantTemp"])
    );
}

#[test]
fn logic_option_stays_out_of_compatible_schema_commands() {
    let run = tsa(&["schema"]);
    assert_eq!(run.code, 0);
    let payload = run.json();
    let commands = payload["data"]["commands"].as_array().unwrap();
    let stats = commands
        .iter()
        .find(|command| command["name"] == "stats")
        .expect("stats command");
    assert!(stats["options"]
        .as_array()
        .unwrap()
        .iter()
        .all(|option| option["name"] != "logic"));
    assert!(!stats["usage"].as_str().unwrap().contains("--logic"));

    let extensions = payload["data"]["extensions"].as_array().unwrap();
    let write = extensions
        .iter()
        .find(|command| command["name"] == "write")
        .expect("write extension");
    assert!(write["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|option| option["name"] == "logic"));
}
