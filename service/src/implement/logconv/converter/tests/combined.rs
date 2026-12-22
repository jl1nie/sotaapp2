//! 公園の新形式(`PotaFormat::Combined`): 1回の運用を1ファイルにし、`MY_POTA_REF`・`POTA_REF` に公園を並べる

use super::super::super::options::{ConversionOptions, HisQth, MyQth, PotaFormat};
use super::super::*;
use super::support::*;
use std::collections::BTreeSet;

fn combined() -> ConversionOptions {
    ConversionOptions {
        pota_format: PotaFormat::Combined,
        ..options(MyQth::Rmks1, HisQth::Qth)
    }
}

fn names(result: &super::super::super::options::ConversionResult) -> BTreeSet<&str> {
    result.files.keys().map(String::as_str).collect()
}

/// 3-fer で、相手が 2-fer: 1交信が1記録になる(従来は、公園ごとの3ファイルに2記録ずつ)
#[test]
fn an_nfer_with_a_two_park_contact_is_one_record_in_one_file() {
    let rows = [
        row(
            "JA1AAA",
            "01:00U",
            "JA-0101 JA-0102",
            "JA-0001 JA-0002 JA-0003",
            "",
        ),
        row("JA1BBB", "01:01U", "", "JA-0001 JA-0002 JA-0003", ""),
    ];
    let result = convert_to_adif(&records(&rows), &combined());
    assert_eq!(result.status, "OK");
    let name = "JA1ZZZ-1@JA-0001_JA-0002_JA-0003-20251018.adi";
    assert_eq!(names(&result), BTreeSet::from([name]));
    assert_eq!(result.file_list, [name]);

    let recs = adif_records(&result.files[name]);
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0]["CALL"], "JA1AAA");
    assert_eq!(recs[0]["MY_POTA_REF"], "JA-0001,JA-0002,JA-0003");
    assert_eq!(recs[0]["POTA_REF"], "JA-0101,JA-0102");
    assert_eq!(recs[1]["CALL"], "JA1BBB");
    assert!(!recs[1].contains_key("POTA_REF"));
    for r in &recs {
        // 従来の項目は書かない(MY_SIG_INFO は公園を1つしか持てない)
        for tag in ["MY_SIG", "MY_SIG_INFO", "SIG", "SIG_INFO", "MY_STATE"] {
            assert!(!r.contains_key(tag), "{tag}");
        }
        assert_eq!(r["STATION_CALLSIGN"], "JA1ZZZ/1");
        assert_eq!(r["OPERATOR"], "JA1ZZZ");
    }
}

/// 公園を移りながらの運用: 自局の公園の組み合わせ(1回の運用)ごとに1ファイル
#[test]
fn each_set_of_my_parks_gets_its_own_file() {
    let rows = [
        row("JA1AAA", "01:00U", "", "JA-0001", ""),
        row("JA1BBB", "02:00U", "", "JA-0002 JA-0003", ""),
        row("JA1CCC", "02:01U", "", "JA-0002 JA-0003", ""),
    ];
    let result = convert_to_adif(&records(&rows), &combined());
    let first = "JA1ZZZ-1@JA-0001-20251018.adi";
    let second = "JA1ZZZ-1@JA-0002_JA-0003-20251018.adi";
    assert_eq!(names(&result), BTreeSet::from([first, second]));
    assert_eq!(result.file_list, [first, second]);
    let calls = |name: &str| -> Vec<String> {
        adif_records(&result.files[name])
            .into_iter()
            .map(|r| r["CALL"].clone())
            .collect()
    };
    assert_eq!(calls(first), ["JA1AAA"]);
    assert_eq!(calls(second), ["JA1BBB", "JA1CCC"]);
}

/// 山と WWFF は、新形式を選んでも従来どおり(参照ごとのファイル)
#[test]
fn summits_and_wwff_are_unchanged() {
    let rows = [row(
        "JA1AAA",
        "01:00U",
        "",
        "JA/TK-001 JA-0001 JAFF-0001",
        "",
    )];
    let per_park = convert_to_adif(&records(&rows), &options(MyQth::Rmks1, HisQth::Qth));
    let result = convert_to_adif(&records(&rows), &combined());
    for name in [
        "JA1ZZZ-1@JA-TK-001-20251018.adi",
        "JA1ZZZ-1@JAFF-0001-20251018.adi",
    ] {
        assert_eq!(result.files[name], per_park.files[name], "{name}");
    }
    assert!(result.files.contains_key("JA1ZZZ-1@JA-0001-20251018.adi"));
    assert_eq!(result.files.len(), 3);
}

/// 所在地(MY_STATE): 所在地が1つに決まる公園から引けたものが、すべて同じときだけ
#[test]
fn my_state_is_written_only_when_the_known_locations_agree() {
    // (公園 → 引けた所在地, MY_STATE)
    type Case = (
        &'static [(&'static str, &'static str)],
        Option<&'static str>,
    );
    let cases: [Case; 4] = [
        (&[("JA-0001", "TK"), ("JA-0002", "TK")], Some("TK")),
        // JA-0002 は複数の県にまたがる(引けない)。JA-0001 から決まる
        (&[("JA-0001", "TK")], Some("TK")),
        (&[("JA-0001", "TK"), ("JA-0002", "KN")], None),
        (&[], None),
    ];
    for (states, want) in cases {
        let mut opts = combined();
        opts.park_states = states
            .iter()
            .map(|(p, s)| (p.to_string(), s.to_string()))
            .collect();
        let rows = [row("JA1AAA", "01:00U", "", "JA-0001 JA-0002", "")];
        let result = convert_to_adif(&records(&rows), &opts);
        let r = &adif_records(&result.files["JA1ZZZ-1@JA-0001_JA-0002-20251018.adi"])[0];
        assert_eq!(r.get("MY_STATE").map(String::as_str), want, "{states:?}");
    }
}

/// 確認だけのときも、ファイルの一覧は新形式のファイル名
#[test]
fn check_lists_the_combined_file() {
    let rows = [row("JA1AAA", "01:00U", "", "JA-0001 JA-0002", "")];
    let result = check_adif(&records(&rows), &combined());
    assert!(result.files.is_empty());
    assert_eq!(result.file_list, ["JA1ZZZ-1@JA-0001_JA-0002-20251018.adi"]);
}

/// API の値: `combined` 以外(未知の値も)は従来の書き方
#[test]
fn unknown_format_values_fall_back_to_per_park() {
    let parse = |v: &str| serde_json::from_str::<PotaFormat>(v).unwrap();
    assert_eq!(parse("\"combined\""), PotaFormat::Combined);
    assert_eq!(parse("\"per_park\""), PotaFormat::PerPark);
    assert_eq!(parse("\"something\""), PotaFormat::PerPark);
    assert_eq!(PotaFormat::default(), PotaFormat::PerPark);
}
