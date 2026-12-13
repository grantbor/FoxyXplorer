//! CPU-only reproducible hit-index benchmark, no GUI, raster or network.
//! cargo run -p foxy-core --release --example hit_bench --locked -- 100001
use std::collections::HashSet;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use foxy_core::domain::{FileSource, Track, TrackPoint, TrackSegment};
use foxy_core::map::hit::{LineElement, TrackLineIndex, nearest_on_segment,
    TRACK_LINE_HIT_RADIUS_PX, TRACK_VERTEX_HIT_RADIUS_PX};
use foxy_core::map::spatial::{Point, QueryRect};
use foxy_core::map::xyz::{Camera, Projection, Viewport, project_world};

const SAMPLES: usize = 240;
const COLD_SAMPLES: usize = 5;
const CHECKS: usize = 12;

fn sample_track(n: usize) -> Arc<Track> {
    let points = (0..n).map(|i| {
        let t = i as f64 / (n - 1) as f64;
        TrackPoint { lon:-1.0+2.0*t,lat:0.02*(t*80.0).sin(),
            ele:None,time:None,hdop:None,speed_m_s:None }
    }).collect();
    Arc::new(Track { id:1,name:"hit-bench".into(),visible:true,color:[0,0,0],
        segments:[TrackSegment { points }].into_iter().collect(),source:FileSource::New,
        props:Default::default(),area:None,needs_simplification:false,
        cached_points:0,cached_distance_m:0.0 })
}

fn query(track: &Track, i: usize, n: usize) -> (Projection, Point, QueryRect) {
    // Deterministic interior points of a long, geographically distributed
    // track. Include distant misses, several zooms and both fractional DPIs.
    let points = &track.segments[0].points;
    let j = ((i*7919 + 17) % (n-1)).min(n-2);
    let a = &points[j];
    let zoom = [10.0,13.0,16.0][i%3];
    let dpi = [1.0,1.25,2.0][(i/3)%3];
    let projection = Camera::from_lat_lon(a.lat,a.lon,zoom).unwrap()
        .projection(Viewport::new(984.0,580.0,dpi).unwrap());
    let pointer = if i%5 == 4 { (492.0,390.0) } else { (494.0,294.0) };
    (projection,pointer,QueryRect::around(pointer,20.0))
}

fn elapsed_ms(start: Instant) -> f64 { start.elapsed().as_secs_f64()*1000.0 }

fn distribution(name: &str, values: &mut [f64]) {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    let median = (values[(n-1)/2] + values[n/2])*0.5;
    let p95 = values[((n*95).div_ceil(100))-1];
    println!("[hit] {name} samples={n} mean_ms={mean:.6} median_ms={median:.6} p95_ms={p95:.6} max_ms={:.6}",values[n-1]);
}

fn main() {
    let n = std::env::args().nth(1).map(|s| s.parse::<usize>().expect("point count"))
        .unwrap_or(100_001);
    assert!((2..=2_000_001).contains(&n),"point count must be between 2 and 2000001");
    let tracks = [sample_track(n)];
    let selected = HashSet::from([1_u64]);
    let queries: Vec<_> = (0..SAMPLES).map(|i| query(&tracks[0],i,n)).collect();
    let mut cold = Vec::new();
    let mut index = TrackLineIndex::default();
    for i in 0..COLD_SAMPLES {
        index.clear();
        let (p,cursor,_) = queries[i];
        let start = Instant::now();
        let q = black_box(index.hit_line(&tracks,p,cursor));
        cold.push(elapsed_ms(start));
        assert_eq!(q.stats.projected_vertices,n);
    }
    let mut line = Vec::new();
    let mut vertex = Vec::new();
    let mut marquee = Vec::new();
    let (mut edges,mut vertices,mut rect_vertices) = (0usize,0usize,0usize);
    let (mut max_edges,mut max_vertices,mut max_rect_vertices) = (0usize,0usize,0usize);
    for &(p,cursor,rect) in &queries {
        let start = Instant::now();
        let q = black_box(index.hit_line(&tracks,p,cursor));
        line.push(elapsed_ms(start));
        assert_eq!(q.stats.projected_vertices,0);
        edges += q.stats.candidate_edges;
        max_edges = max_edges.max(q.stats.candidate_edges);
        let start = Instant::now();
        let q = black_box(index.hit_vertex(&tracks,&selected,p,cursor));
        vertex.push(elapsed_ms(start));
        assert_eq!(q.stats.projected_vertices,0);
        vertices += q.stats.candidate_vertices;
        max_vertices = max_vertices.max(q.stats.candidate_vertices);
        let start = Instant::now();
        let q = black_box(index.vertices_in_rect(&tracks,&selected,p,rect));
        marquee.push(elapsed_ms(start));
        assert_eq!(q.stats.projected_vertices,0);
        rect_vertices += q.stats.candidate_vertices;
        max_rect_vertices = max_rect_vertices.max(q.stats.candidate_vertices);
    }
    let memory = index.memory();
    println!("[hit] points={n} queries={SAMPLES} tracks={} runs={} blocks={} projected_vertices={} index_estimated_bytes={} index_estimated_mib={:.3} source_geometry_bytes={}",
        memory.tracks,memory.runs,memory.blocks,memory.vertices,memory.estimated_bytes,
        memory.estimated_bytes as f64/1048576.0,tracks[0].segments.allocated_bytes());
    distribution("cold_line_including_projection",&mut cold);
    distribution("warm_line",&mut line);
    distribution("warm_vertex",&mut vertex);
    distribution("warm_vertex_marquee",&mut marquee);
    println!("[hit] candidate_edges_mean={:.2} candidate_edges_max={max_edges} candidate_vertices_mean={:.2} candidate_vertices_max={max_vertices} marquee_candidates_mean={:.2} marquee_candidates_max={max_rect_vertices} warm_reprojected=0",
        edges as f64/SAMPLES as f64,vertices as f64/SAMPLES as f64,rect_vertices as f64/SAMPLES as f64);

    // Independent full traversal of the same original, valid unbroken line.
    // Project once for the reference warm scan, never use indexed bounds.
    // Run after timings so its allocations cannot affect index measurements.
    let world: Vec<Point> = tracks[0].segments[0].points.iter()
        .map(|v| project_world(v.lat,v.lon).unwrap()).collect();
    let mut brute = Vec::new();
    let mut hits = 0;
    let mut misses = 0;
    for i in 0..CHECKS {
        let (p,cursor,rect) = queries[i*19];
        let start = Instant::now();
        let mut line_best = None;
        let mut line_limit = TRACK_LINE_HIT_RADIUS_PX;
        for (i,w) in world.windows(2).enumerate() {
            let q = nearest_on_segment(cursor,p.world_to_screen(w[0]),p.world_to_screen(w[1])).unwrap();
            if q.distance_px < line_limit { line_limit=q.distance_px; line_best=Some((i,q.t,q.distance_px)); }
        }
        brute.push(elapsed_ms(start));
        let actual = index.hit_line(&tracks,p,cursor).hit.map(|h| {
            assert_eq!(h.track_id,1);
            assert_eq!(h.segment,0);
            match h.element {
                LineElement::Edge { start,t } => (start,t,h.distance_px),
                _ => panic!("unexpected line element"),
            }
        });
        assert_eq!(actual,line_best,"line mismatch at {cursor:?}");
        if actual.is_some() { hits+=1; } else { misses+=1; }
        let mut vertex_best = None;
        let mut vertex_limit = TRACK_VERTEX_HIT_RADIUS_PX;
        let mut rect_best = Vec::new();
        for (i,&w) in world.iter().enumerate() {
            let (x,y) = p.world_to_screen(w);
            let d = (cursor.0-x).hypot(cursor.1-y);
            if d < vertex_limit { vertex_limit=d; vertex_best=Some((i,d)); }
            if rect.contains(x,y) { rect_best.push(i); }
        }
        let actual = index.hit_vertex(&tracks,&selected,p,cursor).hit.map(|h| {
            assert_eq!(h.vertex.track_id,1);
            assert_eq!(h.vertex.segment,0);
            (h.vertex.point,h.distance_px)
        });
        assert_eq!(actual,vertex_best,"vertex mismatch at {cursor:?}");
        let actual: Vec<_> = index.vertices_in_rect(&tracks,&selected,p,rect).vertices.into_iter().map(|v| {
            assert_eq!(v.track_id,1);
            assert_eq!(v.segment,0);
            v.point
        }).collect();
        assert_eq!(actual,rect_best,"marquee mismatch at {cursor:?}");
    }
    distribution("reference_full_line_scan",&mut brute);
    assert_eq!(hits+misses,CHECKS);
    assert!(hits>0 && misses>0,"benchmark must include hits and misses");
    index.clear();
    assert_eq!(index.memory().estimated_bytes,0);
    println!("[hit] oracle_queries={CHECKS} line_hits={hits} line_misses={misses} line=ok vertex=ok marquee=ok clear=ok status=ok");
}
