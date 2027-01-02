//! Replays the F5 neighbour check over exported regions, old rule against #424's.
//!
//! Input: JSON lines of ocr_regions (snake_case columns, plus page_w / page_h / page_number /
//! chapter_id), no page text. Output: one JSON line per region whose box the new rule changes.
//!
//!   cargo run --example replay_neighbour_rule -- regions.jsonl > changed.jsonl

use std::collections::BTreeMap;
use std::io::BufRead;

use manga_backend::jobs::coordinator::{
    TextBox, grow_into_safe_text, page_text_boxes, region_for_layout, text_box_geometry,
};
use manga_backend::models::OcrRegion;
use serde_json::{Map, Value, json};

const LIMIT: f64 = 0.1;

fn camel(key: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in key.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn rect(b: TextBox) -> (f64, f64, f64, f64) {
    (b.x, b.y, f64::from(b.w), f64::from(b.h))
}

fn overlap(a: TextBox, b: TextBox) -> f64 {
    let (a, b) = (rect(a), rect(b));
    let w = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
    let h = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
    w.max(0.0) * h.max(0.0)
}

fn area(b: TextBox) -> f64 {
    f64::from(b.w) * f64::from(b.h)
}

fn jbox(b: TextBox) -> Value {
    json!([b.x, b.y, b.w, b.h])
}

fn main() {
    let path = std::env::args().nth(1).expect("regions.jsonl");
    let file = std::fs::File::open(path).expect("open");
    let mut pages: BTreeMap<String, Vec<(OcrRegion, Value)>> = BTreeMap::new();
    for line in std::io::BufReader::new(file).lines() {
        let line = line.expect("line");
        if line.trim().is_empty() {
            continue;
        }
        let raw: Map<String, Value> = serde_json::from_str(&line).expect("json");
        let camel_map: Map<String, Value> =
            raw.iter().map(|(k, v)| (camel(k), v.clone())).collect();
        let extra = json!({
            "page_w": raw.get("page_w"), "page_h": raw.get("page_h"),
            "page_number": raw.get("page_number"), "chapter_id": raw.get("chapter_id"),
            "region_type": raw.get("region_type"), "tl_len": raw.get("tl_len"),
        });
        let region: OcrRegion = serde_json::from_value(Value::Object(camel_map)).expect("region");
        pages
            .entry(region.page_id.to_string())
            .or_default()
            .push((region, extra));
    }

    let (mut total, mut grown_now, mut changed) = (0usize, 0usize, 0usize);
    for rows in pages.values() {
        let regions: Vec<OcrRegion> = rows.iter().map(|(r, _)| r.clone()).collect();
        let extra = &rows[0].1;
        let bounds = match (extra["page_w"].as_f64(), extra["page_h"].as_f64()) {
            (Some(w), Some(h)) => Some((w, h)),
            _ => None,
        };
        let neighbours = page_text_boxes(&regions, bounds);
        for (region, extra) in rows {
            total += 1;
            let laid = region_for_layout(region, &regions);
            let inset = text_box_geometry(&laid, bounds);
            let new = grow_into_safe_text(inset, &laid, &regions, &neighbours);
            if new == inset {
                continue;
            }
            let others: Vec<(&OcrRegion, TextBox)> = neighbours
                .iter()
                .filter(|(id, _)| *id != region.id)
                .map(|(id, b)| (regions.iter().find(|r| r.id == *id).unwrap(), *b))
                .collect();
            let old_blockers: Vec<Value> = others
                .iter()
                .filter(|(_, b)| {
                    let shared = overlap(new, *b);
                    shared > overlap(inset, *b) && shared > LIMIT * area(new).min(area(*b))
                })
                .map(|(other, b)| {
                    let shared = overlap(new, *b);
                    let before = overlap(inset, *b);
                    json!({
                        "id": other.id, "box": jbox(*b),
                        "same_bubble": other.bubble_id.is_some() && other.bubble_id == region.bubble_id,
                        "region_type": other.region_type,
                        "overlap_before": before, "overlap_after": shared,
                        "share_of_smaller_before": before / area(inset).min(area(*b)),
                        "share_of_smaller_after": shared / area(new).min(area(*b)),
                    })
                })
                .collect();
            if old_blockers.is_empty() {
                grown_now += 1;
                continue;
            }
            changed += 1;
            let resolution = region
                .ownership_provenance
                .as_ref()
                .and_then(|p| p.get("containerResolution"))
                .cloned();
            println!(
                "{}",
                json!({
                    "page_id": region.page_id, "chapter_id": extra["chapter_id"],
                    "page_number": extra["page_number"], "page_w": extra["page_w"],
                    "region_id": region.id, "region_type": extra["region_type"],
                    "tl_len": extra["tl_len"], "bubble_id": region.bubble_id,
                    "resolution": resolution,
                    "old_box": jbox(inset), "new_box": jbox(new),
                    "width_ratio": f64::from(new.w) / f64::from(inset.w),
                    "height_ratio": f64::from(new.h) / f64::from(inset.h),
                    "old_blockers": old_blockers,
                })
            );
        }
    }
    eprintln!(
        "regions {total}, pages {}, grown under both rules {grown_now}, changed by #424 {changed}",
        pages.len()
    );
}
