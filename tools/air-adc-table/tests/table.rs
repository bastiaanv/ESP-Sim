//! The committed table (components/cgmsim/include/air_adc_table.h) read back through the phone's
//! calculation: each band's raw value reads as its target +-1 mg/dL across 40-120, and spot checks
//! to 400. Synthetic values only (the simulator's); not medical advice. Run with `--release`.
use air_adc_table::{band_seq, steady, BANDS, HI, LO};

fn committed() -> Vec<Vec<u16>> {
    let h = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../components/cgmsim/include/air_adc_table.h")).expect("the table");
    let body = &h[h.find("= {").expect("the array") + 3..];
    let mut rows = Vec::new();
    for part in body.split('{').skip(1) {
        let row: Vec<u16> = part.split('}').next().unwrap().split(',').filter_map(|v| v.trim().parse().ok()).collect();
        rows.push(row);
    }
    rows
}

#[test]
fn the_calculation_reads_each_target_back() {
    let t = committed();
    assert_eq!(t.len(), BANDS as usize);
    let spots = [150u16, 200, 250, 300, 350, 400];
    let mut misses = Vec::new();
    for (b, row) in t.iter().enumerate() {
        assert_eq!(row.len(), usize::from(HI - LO + 1));
        let n = band_seq(b as u32);
        for target in (LO..=120).chain(spots) {
            let got = steady(row[usize::from(target - LO)], n);
            misses.extend(got.filter(|&g| (i32::from(g) - i32::from(target)).abs() <= 1).is_none().then(|| format!("band {b} (record {n}) target {target}: {got:?}")));
        }
    }
    assert!(misses.is_empty(), "{} misses:\n{}", misses.len(), misses.join("\n"));
}
