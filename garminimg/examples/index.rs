//! Measure the experimental all-level IMG name index, optionally search it.
//! The IMG stays read-only; a disposable .img.idx is reused by default.
use garminimg::{Img, Kind, index::{Counts, Entry, IndexOptions, SearchIndex, cache::Source, classification::{Category, MapFamily, ObjectClass}, grouping::{group_matches, group_settlements, MAX_GROUPED_MATCHES}, ranking::{RankContext, RankKey, Ranker}}};
use std::{collections::BTreeMap, env, ffi::OsString, io, mem::size_of, process::ExitCode, time::Instant};

fn print_counts(label: &str, c: Counts) {
    println!("{label}: features={} vertices={} named={} associations={} (points={} lines={} polygons={})",
        c.features, c.vertices, c.named_features, c.associations, c.points, c.lines, c.polygons);
}

#[cfg(target_os = "linux")]
fn print_memory() {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for field in ["VmRSS:", "VmHWM:"] {
            if let Some(line) = status.lines().find(|line| line.starts_with(field)) {
                println!("Process {line}");
            }
        }
    }
}
#[cfg(not(target_os = "linux"))]
fn print_memory() { println!("Process peak RSS: not available in this utility on this platform"); }

fn print_classes(counts: &BTreeMap<ObjectClass, usize>) {
    for category in Category::ALL {
        let count: usize = counts.iter().filter(|(class, _)| class.category() == category)
            .map(|(_, n)| *n).sum();
        if count == 0 { continue; }
        println!("  {}: {count}", category.id());
        for (class, n) in counts.iter().filter(|(class, _)| class.category() == category) {
            println!("    {}: {n}", class.id());
        }
    }
}

fn print_type_stats(index: &SearchIndex, family: MapFamily) {
    let started = Instant::now();
    let mut counts = BTreeMap::new();
    let mut unknown_types = BTreeMap::new();
    for entry in index.entries() {
        let class = entry.object_class(family);
        *counts.entry(class).or_insert(0usize) += 1;
        if class == ObjectClass::Unknown {
            let kind = match entry.kind {
                Kind::Point => "Point", Kind::IndexedPoint => "IndexedPoint",
                Kind::Line => "Line", Kind::Polygon => "Polygon",
            };
            *unknown_types.entry((kind, entry.type_code)).or_insert(0usize) += 1;
        }
    }
    let elapsed = started.elapsed();
    println!("Classification of all associations ({family:?}): {:.3} ms", elapsed.as_secs_f64()*1000.0);
    print_classes(&counts);
    let mut types: Vec<_> = unknown_types.into_iter().collect();
    types.sort_unstable_by(|a,b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    println!("Unknown type/kind pairs: {}; first {} by count", types.len(), types.len().min(20));
    for ((kind, code), count) in types.into_iter().take(20) {
        println!("  {kind} 0x{code:x}: {count}");
    }
}

fn print_result(index: &SearchIndex, e: &Entry, class: ObjectClass, bounds: [i32; 4], members: usize, rank: Option<RankKey>) {
    print!("  {} | {}/{} | {:?} 0x{:x} | {:.6}, {:.6} | {} L{} / {} bits | bounds {:.6},{:.6} .. {:.6},{:.6} | members={members}",
        index.names()[e.name_id as usize].text, class.category().id(), class.id(), e.kind, e.type_code,
        e.position.latitude(), e.position.longitude(), index.sections()[e.section_id as usize], e.level, e.bits,
        garminimg::degrees(bounds[1]), garminimg::degrees(bounds[0]),
        garminimg::degrees(bounds[3]), garminimg::degrees(bounds[2]));
    if let Some(rank) = rank {
        print!(" | rank {} / {}", rank.text.id(), rank.visibility.id());
        if let Some(m) = rank.distance_metres() { print!(" / {:.3} km", m/1000.0); }
    }
    println!();
}

fn read_degrees<const N: usize>(args: &mut impl Iterator<Item=OsString>) -> io::Result<[f64;N]> {
    let mut values = [0.0;N];
    for value in &mut values {
        *value = args.next().and_then(|s| s.to_str().and_then(|s| s.parse::<f64>().ok()))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,"expected decimal degrees (use a decimal point)"))?;
    }
    Ok(values)
}

fn run() -> io::Result<()> {
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, "Usage: index [--no-cache | --rebuild | --verify-cache] [--raw | --inter-level-only] [--strict-lines] [--no-polygon-merge] [--liza-codes] [--type-stats] [--category ID] [--lines-only | --polygons-only] [--ungrouped | --settlement-grouping-only] [--unranked | [--center LAT LON] [--viewport SOUTH WEST NORTH EAST]] [--limit N] [--members] <map.img> [\"search text\"]");
    let mut args = env::args_os().skip(1);
    let mut path = args.next().ok_or_else(usage)?;
    let mut options = IndexOptions::default();
    let mut lines_only = false;
    let mut polygons_only = false;
    let mut no_cache = false;
    let mut rebuild = false;
    let mut verify_cache = false;
    let mut type_stats = false;
    let mut category = None;
    let mut ungrouped = false;
    let mut settlement_grouping_only = false;
    let mut unranked = false;
    let mut center = None;
    let mut viewport = None;
    let mut show_members = false;
    let mut limit = 20usize;
    loop {
        if path == "--no-cache" {
            no_cache = true;
        } else if path == "--rebuild" {
            rebuild = true;
        } else if path == "--verify-cache" {
            verify_cache = true;
        } else if path == "--raw" {
            options.deduplicate = false;
        } else if path == "--inter-level-only" {
            options.merge_lines = false;
            options.merge_polygons = false;
        } else if path == "--strict-lines" {
            options.generalized_lines = false;
        } else if path == "--no-polygon-merge" {
            options.merge_polygons = false;
        } else if path == "--liza-codes" {
            options.liza_water_codes = true;
        } else if path == "--type-stats" {
            type_stats = true;
        } else if path == "--category" {
            let id = args.next().ok_or_else(usage)?;
            category = Some(id.to_str().and_then(Category::from_id).ok_or_else(||
                io::Error::new(io::ErrorKind::InvalidInput, format!("unknown category; expected one of: {}",
                    Category::ALL.map(Category::id).join(", "))))?);
        } else if path == "--ungrouped" {
            ungrouped = true;
        } else if path == "--settlement-grouping-only" {
            settlement_grouping_only = true;
        } else if path == "--unranked" {
            unranked = true;
        } else if path == "--center" {
            if center.is_some() { return Err(usage()); }
            center = Some(read_degrees::<2>(&mut args)?);
        } else if path == "--viewport" {
            if viewport.is_some() { return Err(usage()); }
            viewport = Some(read_degrees::<4>(&mut args)?);
        } else if path == "--members" {
            show_members = true;
        } else if path == "--limit" {
            limit = args.next().and_then(|n| n.to_str().and_then(|s| s.parse::<usize>().ok()))
                .filter(|&n| (1..=1000).contains(&n)).ok_or_else(usage)?;
        } else if path == "--lines-only" {
            lines_only = true;
        } else if path == "--polygons-only" {
            polygons_only = true;
        } else { break; }
        path = args.next().ok_or_else(usage)?;
    }
    let query = args.next().map(|s| s.into_string().map_err(|_| usage())).transpose()?;
    if args.next().is_some() || (show_members && ungrouped) || (lines_only && polygons_only)
        || (ungrouped && settlement_grouping_only) || (settlement_grouping_only && query.is_none())
        || (no_cache && (rebuild || verify_cache))
        || ((category.is_some() || center.is_some() || viewport.is_some() || unranked) && query.is_none())
        || (unranked && (center.is_some() || viewport.is_some())) { return Err(usage()); }
    let rank_context = RankContext::new(center,viewport)?;
    let family = if options.liza_water_codes { MapFamily::LizaAlert } else { MapFamily::Standard };

    // Keep an explicit uncached mode for reproducible measurements of
    // construction and memory, without hashing or filesystem writes.
    let (index, bytes) = if no_cache {
        println!("Cache: disabled");
        let started = Instant::now();
        let mut img = Img::open(&path)?;
        let open_time = started.elapsed();
        let bytes = img.size();
        let started = Instant::now();
        let index = SearchIndex::build_with_options(&mut img, options)?;
        println!("Open: {:.3} s  Scan + build: {:.3} s", open_time.as_secs_f64(), started.elapsed().as_secs_f64());
        (index, bytes)
    } else {
        let started = Instant::now();
        let mut source = Source::open(&path)?;
        println!("Source fingerprint: {:.3} s", started.elapsed().as_secs_f64());
        let bytes = source.size();
        println!("Cache path: {}", source.cache_path().display());
        let mut cached = None;
        if rebuild || verify_cache {
            println!("Cache: forced rebuild");
        } else {
            let started = Instant::now();
            match source.load(options) {
                Ok(index) => {
                    println!("Cache: hit; load: {:.3} s (scan not performed)", started.elapsed().as_secs_f64());
                    println!("Build diagnostics below are from the saved index");
                    cached = Some(index);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => println!("Cache: missing"),
                Err(e) => println!("Cache: not usable ({e}); rebuilding"),
            }
        }
        let index = if let Some(index) = cached { index } else {
            let started = Instant::now();
            let mut img = source.reader()?;
            let open_time = started.elapsed();
            let started = Instant::now();
            let index = SearchIndex::build_with_options(&mut img, options)?;
            drop(img);
            println!("Open: {:.3} s  Scan + build: {:.3} s", open_time.as_secs_f64(), started.elapsed().as_secs_f64());
            let started = Instant::now();
            match source.save(options, &index) {
                Ok(()) => {
                    println!("Cache: saved; save (incl. source recheck): {:.3} s", started.elapsed().as_secs_f64());
                    if verify_cache {
                        let started = Instant::now();
                        let loaded = source.load(options)?;
                        if loaded != index { return Err(io::Error::new(io::ErrorKind::InvalidData, "index round-trip mismatch")); }
                        println!("Cache verification: all entries, names, sections and build statistics identical ({:.3} s)", started.elapsed().as_secs_f64());
                        println!("Verification peak RSS includes both indexes");
                    }
                }
                Err(e) if verify_cache || matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => return Err(e),
                Err(e) => eprintln!("Cache: could not save ({e}); using in-memory index"),
            }
            index
        };
        if let Ok(metadata) = std::fs::metadata(source.cache_path()) {
            if metadata.is_file() { println!("Sidecar on disk: {} bytes ({:.2} MiB)", metadata.len(), metadata.len() as f64 / 1048576.0); }
        }
        (index, bytes)
    };
    let stats = &index.statistics;
    let original: u64 = index.names().iter().map(|n| n.text.len() as u64).sum();
    let normalized: u64 = index.names().iter().map(|n| n.normalized.len() as u64).sum();
    let mib = |n: u64| n as f64 / (1024.0 * 1024.0);

    println!("IMG: {bytes} bytes ({:.2} MiB)", mib(bytes));
    println!("Sections: {}  Subdivisions: {}", index.sections().len(), stats.subdivisions);
    // All per-level counts describe the raw input, before deduplication.
    print_counts("All levels", stats.all);
    print_counts("Finest level of each section", stats.finest);
    for (&(level, bits), &counts) in &stats.levels {
        print_counts(&format!("Level {level}, {bits} bits"), counts);
    }
    let d = &stats.dedup;
    println!("Inter-level dedup: {} (LizaAlert water codes: {})", options.deduplicate, options.liza_water_codes);
    println!("Dedup: removed={} (points={} lines={} polygons={} cross-type={})",
        d.removed(), d.points, d.lines, d.polygons, d.cross_type);
    println!("Dedup: ambiguous={} limited groups={} skipped sections={} skipped associations={}; matching + compaction: {:.3} s",
        d.ambiguous, d.limited_groups, d.skipped_sections, d.skipped_associations, d.matching_time.as_secs_f64());
    println!("Generalized line matching: {} (coverage matches={} multi-fragment={} limited groups={})",
        options.deduplicate && options.merge_lines && options.generalized_lines,
        d.generalized_lines, d.multi_fragment_lines, d.coverage_limited_groups);
    let m = &stats.line_merge;
    println!("Line merge: {} (input named-line vertices={})", options.deduplicate && options.merge_lines, m.input_vertices);
    println!("Line merge: removed={} merged paths={} cross-section joins={} approximate joins={}",
        m.removed, m.merged_paths, m.cross_section_joins, m.approximate_joins);
    println!("Line merge: ambiguous endpoints={} cycle fragments={} limited groups={} skipped associations={} geometry limit={}; processing (incl. line dedup): {:.3} s",
        m.ambiguous_endpoints, m.cycle_fragments, m.limited_groups, m.skipped_associations,
        m.geometry_limit, m.processing_time.as_secs_f64());
    let p = &stats.polygon_merge;
    println!("Polygon merge: {} (input named-polygon vertices={})", options.deduplicate && options.merge_polygons, p.input_vertices);
    println!("Polygon merge: removed={} merged components={} ambiguous groups={} rejected components={}",
        p.removed, p.merged_components, p.ambiguous_groups, p.rejected_components);
    println!("Polygon merge: limited groups={} skipped sections={} skipped associations={}; processing (incl. polygon dedup): {:.3} s",
        p.limited_groups, p.skipped_sections, p.skipped_associations, p.processing_time.as_secs_f64());
    println!("Generalized polygon matching: {} (coverage matches={} limited groups={})",
        options.deduplicate && options.merge_polygons, d.generalized_polygons, d.polygon_coverage_limited_groups);
    println!("Unique display names: {}", index.names().len());
    println!("Name text: {original} bytes ({:.2} MiB); normalized: {normalized} bytes ({:.2} MiB)", mib(original), mib(normalized));
    println!("Entries: {} x {} bytes (in-memory layout, excluding spare capacity)", index.entries().len(), size_of::<Entry>());
    println!("Retained index heap capacity (estimate): {:.2} MiB", mib(index.retained_bytes()));
    print_memory();
    debug_assert_eq!(stats.all.associations, index.entries().len() as u64 + d.removed() + m.removed + p.removed);

    println!("Search classification: {family:?}");
    if type_stats { print_type_stats(&index, family); }

    if let Some(query) = query {
        let ranker = Ranker::new(&index,&query,rank_context);
        let passes = |entry: &Entry, class: ObjectClass| category.is_none_or(|c| class.category() == c)
            && (!lines_only || entry.kind == Kind::Line) && (!polygons_only || entry.kind == Kind::Polygon);
        let started = Instant::now();
        let mut first = Vec::with_capacity(limit);
        let mut group_ids = Vec::new();
        let mut total = 0usize;
        let mut points = 0usize;
        let mut lines = 0usize;
        let mut polygons = 0usize;
        let mut classes = BTreeMap::new();
        let mut filtered = 0usize;
        for id in index.matching_entry_ids(&query) {
            let entry = &index.entries()[id];
            total += 1;
            match entry.kind {
                Kind::Point | Kind::IndexedPoint => points += 1,
                Kind::Line => lines += 1,
                Kind::Polygon => polygons += 1,
            }
            let class = entry.object_class(family);
            *classes.entry(class).or_insert(0usize) += 1;
            if passes(entry,class) {
                filtered += 1;
                if unranked && first.len() < limit { first.push((entry, class)); }
                // Keep one sentinel beyond the limit; never group only the
                // first part of a broad query. Raw totals remain complete.
                if !ungrouped && group_ids.len() <= MAX_GROUPED_MATCHES { group_ids.push(id); }
            }
        }
        // Measure scanning, classification and collecting references, not terminal output.
        let elapsed = started.elapsed();
        println!("Query {query:?}: {total} associations in {:.3} ms (points={points} lines={lines} polygons={polygons})", elapsed.as_secs_f64()*1000.0);
        println!("Query classification (all associations before display filters):");
        print_classes(&classes);
        println!("After display filters: {filtered} associations");
        if unranked {
            println!("Ranking: disabled");
        } else if let Some([lat,lon]) = rank_context.center() {
            println!("Ranking: text -> viewport -> distance; center {lat:.6}, {lon:.6}; viewport: {}", rank_context.has_viewport());
            if let Some([s,w,n,e]) = viewport { println!("Ranking viewport: {s:.6},{w:.6} .. {n:.6},{e:.6}"); }
        } else {
            println!("Ranking: text only (no geographic context)");
        }
        if !ungrouped && filtered <= MAX_GROUPED_MATCHES {
            let started = Instant::now();
            let mut grouped = if settlement_grouping_only {
                group_settlements(&index, &group_ids, family)?
            } else {
                group_matches(&index, &group_ids, family)?
            };
            let elapsed = started.elapsed();
            let gs = &grouped.statistics;
            println!("Settlement grouping: {} associations -> {} groups (mixed point/polygon={}, ambiguous components={}, limited names={}, limited components={})",
                gs.settlement_entries, gs.settlement_groups, gs.mixed_groups, gs.ambiguous_components, gs.limited_names, gs.limited_components);
            if !settlement_grouping_only {
                println!("Settlement labels: coarse attached={} ambiguous={} limited pair names={}",
                    gs.settlement_lod_labels, gs.settlement_lod_ambiguous, gs.settlement_limited_pairs);
                let os = &gs.other;
                println!("Other grouping: {} eligible associations -> {} groups (mixed point/polygon={}, ambiguous components={}, limited names={}, limited components={}, limited gap names={})",
                    os.entries, os.groups, os.mixed_groups, os.ambiguous_components, os.limited_names, os.limited_components, os.limited_gap_names);
                println!("Line gap links: short={} long={} (heuristic; not proof of identity)", os.short_gap_links, os.long_gap_links);
                println!("Context grouping: river water areas={} water labels={} restricted area labels={} limited pair names={}",
                    os.contextual_water_areas, os.contextual_water_labels, os.contextual_restricted_labels, os.limited_pair_names);
                println!("Area grouping: forest gap links={} park labels={}",
                    os.short_area_gap_links, os.contextual_park_labels);
                let cs = &gs.culverts;
                println!("Culvert collections: {} independent structures -> {} collections; ambiguous={} limited names={}",
                    cs.collected, cs.collections, cs.ambiguous, cs.limited_names);
                let ts = &os.transport;
                println!("Transport grouping: stops {} associations -> {} groups; airport candidates={} airport results={} attached infrastructure={} ambiguous assignments={}",
                    ts.stop_entries, ts.stop_groups, ts.airport_entries, ts.airport_groups,
                    ts.airport_associated_infrastructure, ts.ambiguous_assignments);
            }
            let mut grouped_classes = BTreeMap::new();
            for group in &grouped.groups {
                let class = index.entries()[group.representative].object_class(family);
                *grouped_classes.entry(class).or_insert(0usize) += 1;
            }
            let started = Instant::now();
            if !unranked { ranker.rank_groups(&mut grouped.groups); }
            let rank_time = started.elapsed();
            println!("Grouped results: {} ({} associations preserved); grouping {:.3} ms; first {} shown ({})",
                grouped.groups.len(), filtered, elapsed.as_secs_f64()*1000.0, grouped.groups.len().min(limit),
                if unranked { "not ranked" } else { "ranked" });
            if !unranked { println!("Ranking time: {:.3} ms", rank_time.as_secs_f64()*1000.0); }
            print_classes(&grouped_classes);
            for group in grouped.groups.iter().take(limit) {
                let e = &index.entries()[group.representative];
                let class = e.object_class(family);
                print_result(&index, e, class, group.bounds, group.members.len(),
                    (!unranked).then(|| ranker.group_key(group)));
                if group.is_collection(&index, family) { println!("    collection: {} independent culverts", group.members.len()); }
                if show_members && group.members.len() > 1 {
                    for &id in &group.members {
                        let member = &index.entries()[id];
                        print!("    member #{id}: ");
                        print_result(&index, member, member.object_class(family), member.bounds, 1, None);
                    }
                }
            }
        } else {
            if !ungrouped { println!("Grouping skipped: query exceeds {MAX_GROUPED_MATCHES} display associations; refine the query or category"); }
            if unranked {
                println!("First {} associations shown (not ranked, not grouped)", first.len());
                for (e, class) in first { print_result(&index, e, class, e.bounds, 1, None); }
            } else {
                // Grouping may be disabled or over budget. Scan all matching
                // IDs again for bounded-memory top-K, rather than ranking only
                // the first limit or MAX_GROUPED_MATCHES entries.
                let started = Instant::now();
                let top = ranker.top_entries(index.matching_entry_ids(&query).filter(|&id| {
                    let e = &index.entries()[id];
                    passes(e,e.object_class(family))
                }),limit);
                println!("Ranking time (incl. second scan): {:.3} ms", started.elapsed().as_secs_f64()*1000.0);
                println!("First {} of {filtered} associations shown (ranked, not grouped)", top.len());
                for key in top {
                    let e = &index.entries()[key.entry_id];
                    print_result(&index,e,e.object_class(family),e.bounds,1,Some(key));
                }
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("index: {e}"); ExitCode::FAILURE }
    }
}
