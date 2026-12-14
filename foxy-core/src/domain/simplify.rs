use crate::domain::{Track, TrackPoint};
use crate::domain::track::recompute_track_stats;

/// Default of the existing desktop simplification preference, in metres.
pub const DEFAULT_TOLERANCE_M: f64 = 2.2;

/// Параметры плоской проекции одного анализируемого отрезка.
/// Вычисляются один раз на отрезок, а не для каждой промежуточной точки.
struct ProjectedSegment {
    kx: f64,
    ax: f64,
    ay: f64,
    dx: f64,
    dy: f64,
    l2: f64,
}

const KY: f64 = 111_320.0;

impl ProjectedSegment {
    fn new(a: &TrackPoint, b: &TrackPoint) -> Self {
        let lat_c = ((a.lat + b.lat) / 2.0).to_radians();
        let kx = 111_320.0 * lat_c.cos();
        let ax = a.lon * kx;
        let ay = a.lat * KY;
        let bx = b.lon * kx;
        let by = b.lat * KY;
        let dx = bx - ax;
        let dy = by - ay;
        let l2 = dx * dx + dy * dy;
        Self { kx, ax, ay, dx, dy, l2 }
    }

    /// Квадрат расстояния до конечного отрезка (в метрах).
    fn perp_dist_sq(&self, p: &TrackPoint) -> f64 {
        let px = p.lon * self.kx;
        let py = p.lat * KY;

        if self.l2 == 0.0 {
            return (px - self.ax).powi(2) + (py - self.ay).powi(2);
        }

        let t = ((px - self.ax) * self.dx + (py - self.ay) * self.dy) / self.l2;
        let t = t.clamp(0.0, 1.0);
        let proj_x = self.ax + t * self.dx;
        let proj_y = self.ay + t * self.dy;

        (px - proj_x).powi(2) + (py - proj_y).powi(2)
    }
}

/// Итеративный Дуглас-Пекер: отмечаем исходные точки без копирования
/// промежуточных векторов. Формулы и строгие сравнения прежние.
fn retained_points(pts: &[TrackPoint], tol_sq: f64) -> Vec<bool> {
    if pts.len() <= 2 {
        return vec![true; pts.len()];
    }

    let mut keep = vec![false; pts.len()];
    let last = pts.len() - 1;
    keep[0] = true;
    keep[last] = true;
    let mut pending = vec![(0, last)];

    while let Some((first, last)) = pending.pop() {
        let segment = ProjectedSegment::new(&pts[first], &pts[last]);
        let mut max_d = 0.0;
        let mut idx = first;

        // Как раньше: при равных расстояниях оставляем первую точку.
        for (offset, p) in pts[first + 1..last].iter().enumerate() {
            let d = segment.perp_dist_sq(p);
            if d > max_d {
                max_d = d;
                idx = first + 1 + offset;
            }
        }

        if max_d > tol_sq {
            keep[idx] = true;
            // Стек LIFO: левая часть обрабатывается первой, как при рекурсии.
            if last - idx > 1 {
                pending.push((idx, last));
            }
            if idx - first > 1 {
                pending.push((first, idx));
            }
        }
    }
    keep
}

/// Упрощает трек, удаляя точки, которые лежат ближе `tolerance_m` метров к линии
pub fn simplify_track(track: &mut Track, tolerance_m: f64) {
    let tol_sq = tolerance_m * tolerance_m;

    for seg in &mut track.segments {
        if seg.points.len() > 2 {
            let keep = retained_points(&seg.points, tol_sq);
            // Сохраняем исходные точки и их порядок без клонирования.
            let mut marks = keep.into_iter();
            seg.points.retain(|_| marks.next().expect("one marker per point"));
            // Освобождаем избыточную память после существенного упрощения.
            if seg.points.len() < seg.points.capacity() / 2 {
                seg.points.shrink_to_fit();
            }
        }
    }

    // После упрощения нужно пересчитать кэш (количество точек и расстояние)
    track.needs_simplification = false;
    recompute_track_stats(track);
}

pub fn simplify_points(pts: &[TrackPoint], tolerance_m: f64) -> Vec<TrackPoint> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let keep = retained_points(pts, tolerance_m * tolerance_m);
    let mut result = Vec::with_capacity(keep.iter().filter(|&&mark| mark).count());
    result.extend(pts.iter().zip(keep).filter_map(|(p, mark)| mark.then(|| p.clone())));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Исходный алгоритм до оптимизации — эталон для сравнения.
    fn reference_dist_sq(p: &TrackPoint, a: &TrackPoint, b: &TrackPoint) -> f64 {
        // Плоская аппроксимация (достаточно для треков)
        let lat_c = ((a.lat + b.lat) / 2.0).to_radians();
        let kx = 111_320.0 * lat_c.cos(); // метров в 1 градусе долготы
        let ky = 111_320.0;               // метров в 1 градусе широты

        let ax = a.lon * kx;
        let ay = a.lat * ky;
        let bx = b.lon * kx;
        let by = b.lat * ky;
        let px = p.lon * kx;
        let py = p.lat * ky;

        let dx = bx - ax;
        let dy = by - ay;
        let l2 = dx * dx + dy * dy;

        if l2 == 0.0 {
            return (px - ax).powi(2) + (py - ay).powi(2);
        }

        let t = ((px - ax) * dx + (py - ay) * dy) / l2;
        let t = t.clamp(0.0, 1.0);
        let proj_x = ax + t * dx;
        let proj_y = ay + t * dy;

        (px - proj_x).powi(2) + (py - proj_y).powi(2)
    }

    /// Рекурсивный алгоритм Дугласа-Пекера для одного сегмента
    fn reference_simplify(pts: &[TrackPoint], tol_sq: f64) -> Vec<TrackPoint> {
        if pts.len() <= 2 {
            return pts.to_vec();
        }

        let mut max_d = 0.0;
        let mut idx = 0;

        for i in 1..pts.len() - 1 {
            let d = reference_dist_sq(&pts[i], &pts[0], &pts[pts.len() - 1]);
            if d > max_d {
                max_d = d;
                idx = i;
            }
        }

        if max_d > tol_sq {
            let mut left = reference_simplify(&pts[0..=idx], tol_sq);
            let right = reference_simplify(&pts[idx..], tol_sq);

            // Убираем дублирующуюся точку на стыке
            left.pop();
            left.extend(right);
            left
        } else {
            vec![pts[0].clone(), pts[pts.len() - 1].clone()]
        }
    }

    fn point(lon: f64, lat: f64, i: usize) -> TrackPoint {
        TrackPoint {
            lon,
            lat,
            ele: Some(i as f64 + 0.25),
            time: Some(i as f64),
            hdop: Some(i as f64 + 0.5),
            speed_m_s: Some(i as f64 + 0.75),
        }
    }

    fn fingerprint(p: &TrackPoint) -> (u64, u64, Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
        (p.lon.to_bits(), p.lat.to_bits(), p.ele.map(f64::to_bits),
            p.time.map(f64::to_bits), p.hdop.map(f64::to_bits),
            p.speed_m_s.map(f64::to_bits))
    }

    fn assert_same(pts: &[TrackPoint], tolerance: f64) {
        let expected = reference_simplify(pts, tolerance * tolerance);
        let actual = simplify_points(pts, tolerance);
        assert_eq!(actual.iter().map(fingerprint).collect::<Vec<_>>(),
                   expected.iter().map(fingerprint).collect::<Vec<_>>(),
                   "points={}, tolerance={}", pts.len(), tolerance);
    }

    #[test]
    fn matches_original_on_edge_cases() {
        let cases = [
            vec![],
            vec![point(16.0, 48.0, 0)],
            vec![point(16.0, 48.0, 0), point(16.1, 48.1, 1)],
            (0..20).map(|i| point(16.0, 48.0, i)).collect(),
            vec![point(0.0, 0.0, 0), point(0.0001, 0.0, 1),
                 point(0.0001, 0.0, 2), point(0.0, 0.0, 3)],
            vec![point(0.0, 0.0, 0), point(0.002, 0.001, 1),
                 point(-0.002, 0.001, 2), point(0.0, 0.002, 3)],
            vec![point(179.99, 60.0, 0), point(-179.99, 60.001, 1),
                 point(-179.98, 60.0, 2)],
        ];
        for pts in &cases {
            for tol in [0.0, 0.1, 2.2, 10.0, 1000.0, f64::INFINITY, f64::NAN] {
                assert_same(pts, tol);
            }
        }
        // Точка на точной границе допуска: сохраняется только при d² > tol².
        let pts = [point(0.0, 0.0, 0), point(0.0, 1.0 / KY, 1),
                   point(0.0, 0.0, 2)];
        let tol = reference_dist_sq(&pts[1], &pts[0], &pts[2]).sqrt();
        for t in [tol * (1.0 - 1e-12), tol, tol * (1.0 + 1e-12)] {
            assert_same(&pts, t);
        }
    }

    #[test]
    fn matches_original_on_generated_tracks() {
        let mut seed = 0x1234_5678_u32;
        for lat in [-75.0, 0.0, 48.0, 60.0, 85.0] {
            for n in [3, 17, 128, 1024] {
                let mut pts = Vec::new();
                let mut y = lat;
                for i in 0..n {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    y += ((seed % 201) as f64 - 100.0) * 0.000_000_5;
                    pts.push(point(16.0 + i as f64 * 0.000_01, y, i));
                }
                for tol in [0.0, 0.1, 1.0, 2.2, 5.0, 10.0, 100.0] {
                    assert_same(&pts, tol);
                }
            }
        }
    }

    #[test]
    fn track_segments_and_cached_stats_match_original() {
        use crate::domain::{FileSource, TrackProps, TrackSegment};
        let mut track = Track {
            id: 1,
            name: "test".into(),
            color: [255, 0, 0],
            visible: true,
            segments: vec![
                TrackSegment { points: vec![] },
                TrackSegment { points: vec![point(16.0, 48.0, 0)] },
                TrackSegment { points: (0..256).map(|i| {
                    point(16.0 + i as f64 * 0.000_01,
                          48.0 + (i % 3) as f64 * 0.000_01, i)
                }).collect() },
                TrackSegment { points: vec![point(16.1, 48.1, 0), point(16.2, 48.2, 1)] },
            ].into(),
            source: FileSource::New,
            props: TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 0,
            cached_distance_m: 0.0,
        };
        let mut expected = track.clone();
        for seg in &mut expected.segments {
            seg.points = reference_simplify(&seg.points, 2.2_f64 * 2.2);
        }
        recompute_track_stats(&mut expected);
        simplify_track(&mut track, 2.2);
        assert_eq!(track.segments.len(), expected.segments.len());
        for (actual, expected) in track.segments.iter().zip(&expected.segments) {
            assert_eq!(actual.points.iter().map(fingerprint).collect::<Vec<_>>(),
                       expected.points.iter().map(fingerprint).collect::<Vec<_>>());
        }
        assert_eq!(track.cached_points, expected.cached_points);
        assert_eq!(track.cached_distance_m.to_bits(), expected.cached_distance_m.to_bits());
    }

    #[test]
    fn simplification_clears_marker_even_if_no_points_are_removed() {
        use crate::domain::{FileSource, TrackProps, TrackSegment};
        let mut track = Track {
            id: 1, name: "Imported".into(), color: [0; 3], visible: true,
            segments: vec![TrackSegment { points: vec![point(16.0, 48.0, 0), point(16.1, 48.1, 1)] }].into(),
            source: FileSource::File { path: "test.gpx".into(), read_only: true },
            props: TrackProps::default(), area: None, needs_simplification: true,
            cached_points: 2, cached_distance_m: 0.0,
        };
        let before = track.clone();
        simplify_track(&mut track, 2.2);
        assert!(!track.needs_simplification);
        assert!(before.needs_simplification);
        assert_eq!(track.cached_points, 2);
        assert_eq!(track.source, before.source);
    }

    #[test]
    fn handles_unbalanced_zigzag_without_recursion() {
        let pts: Vec<_> = (0..4096)
            .map(|i| point(i as f64 * 0.000_01, (i % 2) as f64 * 0.000_1, i))
            .collect();
        let actual = simplify_points(&pts, 0.1);
        assert_eq!(actual.len(), pts.len());
        assert!(actual.iter().zip(&pts).all(|(a, b)| fingerprint(a) == fingerprint(b)));
    }

    #[test]
    fn handles_one_million_collinear_points() {
        let pts: Vec<_> = (0..1_000_000)
            .map(|i| point(16.0, 48.0 + i as f64 * 0.000_000_1, i))
            .collect();
        let actual = simplify_points(&pts, 0.1);
        assert_eq!(actual.len(), 2);
        assert_eq!(fingerprint(&actual[0]), fingerprint(&pts[0]));
        assert_eq!(fingerprint(&actual[1]), fingerprint(pts.last().unwrap()));
    }
}
