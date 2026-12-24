use super::*;
use flate2::{Compression, write::GzEncoder};
use std::io::Write;

fn gzip(text: &str) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::default());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap()
}
fn shape(args: Value) -> Shape {
    Shape::parse(args.as_object().unwrap()).unwrap()
}
const SALES: &str = "SKU\tTitle\tUnits\tDeveloper Proceeds\tCustomer Currency\tCurrency of Proceeds\n\
007\t\"Quoted\" App\t2\t0.70\tUSD\tUSD\n\
007\tApp\t3\t70\tJPY\tJPY\n\
008\tApp\t-1\t0.70\tUSD\tUSD\n";

#[test]
fn typed_rows_columns_and_truncation() {
    let out = render(&gzip(SALES), false, &shape(json!({"limit":2}))).unwrap();
    assert_eq!(out["total_row_count"], 3);
    assert_eq!(out["returned_row_count"], 2);
    assert_eq!(out["truncated"], true);
    assert_eq!(out["column_names"][1], "Title");
    assert_eq!(out["rows"][0]["SKU"], "007");
    assert_eq!(out["rows"][0]["Title"], "\"Quoted\" App");
    assert_eq!(out["rows"][0]["Units"], 2);
    assert_eq!(out["rows"][0]["Developer Proceeds"], "0.70");
    assert!(out.get("totals").is_none());
    let page = render(
        &gzip(SALES),
        false,
        &shape(json!({"offset":2,"columns":["Units"]})),
    )
    .unwrap();
    assert_eq!(page["rows"], json!([{"Units":-1}]));
}

#[test]
fn currencies_are_never_summed_together() {
    let args = json!({"limit":0,"sum_columns":["Units"],
        "weighted_sums":[{"column":"Developer Proceeds","times":"Units"}]});
    let out = render(&gzip(SALES), false, &shape(args)).unwrap();
    assert_eq!(out["totals"][0]["groups"][0]["sum"], "4");
    let money = out["totals"][1]["groups"].as_array().unwrap();
    assert_eq!(money.len(), 2);
    assert_eq!(money[0]["by"]["Currency of Proceeds"], "JPY");
    assert_eq!(money[0]["sum"], "210");
    assert_eq!(money[1]["sum"], "0.7");
}

#[test]
fn unsafe_sums_are_refused() {
    let run = |text: &str, args: Value| render(&gzip(text), false, &shape(args));
    let per_unit = run(SALES, json!({"sum_columns":["Developer Proceeds"]}));
    assert!(per_unit.unwrap_err().to_string().contains("weighted_sums"));
    let unique = run(
        "Unique Devices\tDay\n1\tx\n",
        json!({"sum_columns":["Unique Devices"]}),
    );
    assert!(unique.unwrap_err().to_string().contains("not additive"));
    let no_currency = run("Amount\tDay\n1.5\tx\n", json!({"sum_columns":["Amount"]}));
    assert!(no_currency.unwrap_err().to_string().contains("currency"));
    assert!(run(SALES, json!({"columns":["Nope"]})).is_err());
    assert!(run(SALES, json!({"sum_columns":["Title"]})).is_err());
}

#[test]
fn weighted_sum_operands_cannot_bypass_additivity() {
    let body = gzip(
        "Ones\tUnique Devices\tUnique Counts\tSKU\tDeveloper Proceeds\tUnits\tCurrency\n\
1\t5\t5\t9\t2\t3\tUSD\n",
    );
    for (column, times, expected) in [
        ("Ones", "Unique Devices", "not additive"),
        ("Unique Devices", "Units", "not additive"),
        ("Ones", "Unique Counts", "not additive"),
        ("Ones", "SKU", "not a quantity"),
        ("Ones", "Developer Proceeds", "not a quantity"),
        ("Units", "Ones", "not a quantity"),
    ] {
        let args = json!({"weighted_sums":[{"column":column,"times":times}]});
        let error = render(&body, false, &shape(args)).unwrap_err().to_string();
        assert!(error.contains(expected), "{column} x {times}: {error}");
    }
}

#[test]
fn unit_count_columns_remain_valid_multipliers() {
    for times in ["Quantity", "Active Standard Price Subscriptions"] {
        let body = gzip(&format!(
            "Partner Share\t{times}\tPartner Share Currency\n2.5\t4\tEUR\n2.5\t-1\tEUR\n"
        ));
        let args = json!({"weighted_sums":[{"column":"Partner Share","times":times}]});
        let out = render(&body, false, &shape(args)).unwrap();
        assert_eq!(out["totals"][0]["groups"][0]["sum"], "7.5", "{times}");
    }
}

#[test]
fn finance_total_lines_are_separate_and_checked() {
    let body = "Quantity\tExtended Partner Share\tPartner Share Currency\n1\t2.5\tEUR\n\
Total_Rows\t1\nTotal_Amount\t2.5\n";
    let out = render(
        &gzip(body),
        true,
        &shape(json!({"sum_columns":["Extended Partner Share"],"group_by":["Quantity"]})),
    )
    .unwrap();
    assert_eq!(out["total_row_count"], 1);
    assert_eq!(out["report_totals_from_apple"]["Total_Amount"], "2.5");
    assert_eq!(
        out["totals"][0]["groups"][0]["by"],
        json!({"Quantity":"1","Partner Share Currency":"EUR"})
    );
    let short = body.replace("Total_Rows\t1", "Total_Rows\t2");
    assert!(render(&gzip(&short), true, &shape(json!({}))).is_err());
}

#[test]
fn corrupt_oversized_and_irregular_input_is_an_error() {
    let empty = shape(json!({}));
    let good = gzip(SALES);
    assert!(render(&good[..good.len() - 5], false, &empty).is_err());
    assert!(render(b"opaque TSV", false, &empty).is_err());
    assert!(render(b"", false, &empty).is_err());
    assert!(render(&gzip(""), false, &empty).is_err());
    assert!(render(&gzip("a\tb\n1\n"), false, &empty).is_err());
    assert!(render(&gzip("a\tb\n1\t2\t3\n"), false, &empty).is_err());
    let huge = "x".repeat(MAX_EXPANDED as usize + 1);
    assert!(render(&gzip(&huge), false, &empty).is_err());
    let header_only = render(&gzip("a\tb\n"), false, &empty).unwrap();
    assert_eq!(header_only["total_row_count"], 0);
}

#[test]
fn pages_are_bounded_by_size_without_skipping_rows() {
    let row = format!("{}\t1\n", "x".repeat(1_000));
    let text = format!("Title\tUnits\n{}", row.repeat(200));
    let out = render(&gzip(&text), false, &shape(json!({}))).unwrap();
    let shown = out["rows"].as_array().unwrap().len();
    assert!(shown > 0 && shown < 100);
    assert_eq!(out["returned_row_count"], shown);
    assert_eq!(out["next_offset"], shown);
    assert!(out.to_string().len() < crate::output::DEFAULT_MAX_BYTES);
    let last = render(&gzip(&text), false, &shape(json!({"offset":199}))).unwrap();
    assert_eq!(last["returned_row_count"], 1);
    assert!(last.get("next_offset").is_none());
}
