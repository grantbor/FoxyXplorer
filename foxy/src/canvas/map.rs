use std::time::Instant;

use iced::widget::canvas::{self, Geometry};
use iced::widget::image::Handle as ImageHandle;
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

use crate::osm;
use crate::util::geo::{affine};
use crate::{App, Message, BasemapSource};
use crate::util::geo::dist_to_segment;
use crate::t;

pub struct MapProgram<'a> {
    pub app: &'a App,
}

/// Hit-test the small grid-node marker and, when enabled, its adjacent label.
fn grid_node_hit_test(click: Point, pt: Point, name: &str, show_label: bool) -> bool {
    if (click.x - pt.x).hypot(click.y - pt.y) <= 10.0 { return true; }
    if !show_label || name.is_empty() { return false; }
    // The geometry matches GridProgram's node label layout.
    let size = 13.0_f32;
    let pad = 3.0_f32;
    let width = name.chars().count() as f32 * size * 0.55 + pad * 2.0;
    let height = size + pad * 2.0;
    let left = pt.x + 6.0;
    let top = pt.y - 6.0 - height;
    click.x >= left && click.x <= left + width
        && click.y >= top && click.y <= top + height
}

/// Fit a Wikimapia name into the standard 220 px context menu header.
fn wikimapia_menu_label(name: &str) -> String {
    // The menu has 4 px outer and 12 px label padding on each side.
    // Measure using the existing 14 px label helper (16 px extra padding),
    // conservatively fitting the actual 13 px menu font.
    let fits = |s: &str| super::waypoint_label::waypoint_label_bounds(Point::ORIGIN, s).width <= 200.0;
    if fits(name) { return name.to_owned(); }
    let mut prefix = name.to_owned();
    while !prefix.is_empty() {
        prefix.pop();
        let candidate = format!("{}…", prefix.trim_end());
        if fits(&candidate) { return candidate; }
    }
    "…".to_owned()
}

fn reference_point_menu(name: &str, lat: f64, lon: f64) -> Vec<crate::ContextMenuItem> {
    let add_label = t!("msg_0246");
    vec![
        crate::ContextMenuItem::Label(name.to_string()),
        crate::ContextMenuItem::Action(
            t!("msg_0073").to_string(),
            Message::CopyCoordinates(lat, lon),
        ),
        crate::ContextMenuItem::Action(
            add_label.to_string(),
            Message::AddNamedWaypoint(name.to_string(), lon, lat),
        ),
    ]
}

impl<'a> canvas::Program<Message> for MapProgram<'a> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<iced::widget::Action<Message>> {
        // Never deliver map gestures to tools while any modal is open,
        // even if a future overlay stops capturing a particular event.
        if self.app.modal.is_some() {
            return None;
        }
        // A floating list is not modal: map gestures remain available everywhere
        // except inside its actual rectangle and during a header drag.
        if self.app.fullscreen_lists.has_gesture()
            || cursor.position().is_some_and(|p| self.app.fullscreen_lists_contains(p))
        {
            return None;
        }

        // In review mode a click on a red suspicious interval focuses it in
        // the sidebar. The usual map context menu is intentionally disabled.
        if let Some(inspect) = &self.app.track_inspection {
            if let iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Right)) = event {
                return None;
            }
            if inspect.preview_segments.is_none() {
                if let iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) = event {
                    if let Some(pos) = cursor.position_in(bounds) {
                        if let Some(track) = self.app.tracks.iter().find(|t| t.id == inspect.track_id) {
                            let to_screen = |p: &crate::domain::TrackPoint| {
                                let (x, y) = crate::util::geo::merc_of(p.lon, p.lat);
                                Point::new(
                                    bounds.width / 2.0 + ((x - self.app.cx) / self.app.scale) as f32,
                                    bounds.height / 2.0 - ((y - self.app.cy) / self.app.scale) as f32,
                                )
                            };
                            for (index, region) in inspect.report.ranges.iter().enumerate() {
                                let Some(segment) = track.segments.get(region.segment) else { continue };
                                let pts = &segment.points[region.start..=region.end];
                                if pts.windows(2).any(|w| dist_to_segment(pos, to_screen(&w[0]), to_screen(&w[1])) < 11.0)
                                    || pts.first().is_some_and(|p| { let q = to_screen(p); (pos.x - q.x).hypot(pos.y - q.y) < 11.0 })
                                {
                                    return Some(iced::widget::Action::publish(Message::InspectionFocus(index)));
                                }
                            }
                        }
                    }
                }
            }
        }

        // ============================================================
        // ПРАВАЯ КНОПКА — КОНТЕКСТНОЕ МЕНЮ
        // ============================================================
        if let iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Right)) = event {
            if let Some(pos) = cursor.position_in(bounds) {
                let hw = bounds.width / 2.0;
                let hh = bounds.height / 2.0;
                let mx = self.app.cx + (pos.x as f64 - hw as f64) * self.app.scale;
                let my = self.app.cy - (pos.y as f64 - hh as f64) * self.app.scale;
                let (lon, lat) = crate::util::geo::lonlat_of(mx, my);

                // --- Hit-test: waypoints (радиус 20 px) ---
                let mut hit_wp = None;
                let mut min_wp = 20.0_f32;
                for wp in &self.app.waypoints {
                    if !wp.visible { continue; }
                    let (wmx, wmy) = crate::util::geo::merc_of(wp.lon, wp.lat);
                    let sp = Point::new(
                        hw + ((wmx - self.app.cx) / self.app.scale) as f32,
                        hh - ((wmy - self.app.cy) / self.app.scale) as f32,
                    );
                    let d = (pos.x - sp.x).hypot(pos.y - sp.y);
                    if d < min_wp { min_wp = d; hit_wp = Some(wp.id); }
                }

                // --- Hit-test: треки (радиус 15 px до линии или до точки) ---
                let mut hit_track = None;
                if hit_wp.is_none() {
                    hit_track = self.app.tracks_cache.hit_track_line(self.app, pos, 15.0, |(mx, my)| {
                        Point::new(hw + ((mx - self.app.cx) / self.app.scale) as f32,
                            hh - ((my - self.app.cy) / self.app.scale) as f32)
                    });
                    if hit_track.is_none() {
                        hit_track = self.app.tracks.iter().rev().find(|t|
                            t.visible && crate::area::hit_interior(t, pos, bounds.size(), self.app.cx, self.app.cy, self.app.scale))
                            .map(|t| t.id);
                    }
                }

                // ============================================================
                // ПРИОРИТЕТ 1: под курсором waypoint
                // ============================================================
                if let Some(id) = hit_wp {
                    if let Some(w) = self.app.waypoints.iter().find(|w| w.id == id) {
                        let items = vec![
                            crate::ContextMenuItem::Label(w.name.clone()),
                            crate::ContextMenuItem::Action(
                                t!("msg_0073").to_string(),
                                Message::CopyCoordinates(w.lat, w.lon),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0074").to_string(),
                                Message::OpenWaypointProps(id),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0062").to_string(),
                                Message::OpenWaypointProjection(id),
                            ),
                            crate::ContextMenuItem::Separator,
                            crate::ContextMenuItem::Action(
                                t!("msg_0075").to_string(),
                                Message::DeleteWaypointById(id),
                            ),
                        ];
                        return Some(iced::widget::Action::publish(
                            Message::ShowContextMenu(self.app.global_cursor, items),
                        ));
                    }
                }

                // ============================================================
                // ПРИОРИТЕТ 2: видимый узел сетки (выше Wiki и треков)
                // ============================================================
                if self.app.show_grid {
                    if let Some(grid) = &self.app.grid {
                        // Later nodes are painted last, so test them first.
                        for node in grid.nodes.iter().rev() {
                            let (nx, ny) = crate::util::geo::merc_of(node.lon, node.lat);
                            let pt = Point::new(
                                hw + ((nx - self.app.cx) / self.app.scale) as f32,
                                hh - ((ny - self.app.cy) / self.app.scale) as f32,
                            );
                            if grid_node_hit_test(pos, pt, &node.name, self.app.show_labels) {
                                return Some(iced::widget::Action::publish(
                                    Message::ShowContextMenu(
                                        self.app.global_cursor,
                                        reference_point_menu(&node.name, node.lat, node.lon),
                                    ),
                                ));
                            }
                        }
                    }
                }

                // ============================================================
                // ПРИОРИТЕТ 3: видимая точка Wiki-WPT или её подпись
                // ============================================================
                if self.app.show_wiki {
                    for wiki in self.app.wiki_points.iter().rev() {
                        let (wx, wy) = crate::util::geo::merc_of(wiki.lon, wiki.lat);
                        let pt = Point::new(
                            hw + ((wx - self.app.cx) / self.app.scale) as f32,
                            hh - ((wy - self.app.cy) / self.app.scale) as f32,
                        );
                        // Match the culling in WikiProgram, including its margin.
                        if pt.x < -200.0 || pt.x > bounds.width + 200.0
                            || pt.y < -60.0 || pt.y > bounds.height + 60.0 {
                            continue;
                        }
                        if super::waypoint_label::waypoint_label_hit_test(pt, &wiki.name, pos) {
                            return Some(iced::widget::Action::publish(
                                Message::ShowContextMenu(
                                    self.app.global_cursor,
                                    reference_point_menu(&wiki.name, wiki.lat, wiki.lon),
                                ),
                            ));
                        }
                    }
                }

                // ============================================================
                // ПРИОРИТЕТ 4: под курсором трек
                // ============================================================
                if let Some(id) = hit_track {
                    if let Some(t) = self.app.tracks.iter().find(|t| t.id == id) {
                        // Ищем ближайшую точку этого трека к клику (для "Разделить здесь")
                        let mut best_seg = 0usize;
                        let mut best_pt = 0usize;
                        let mut best_d = f32::MAX;
                        for (seg_idx, seg) in t.segments.iter().enumerate() {
                            for (pt_idx, p) in seg.points.iter().enumerate() {
                                let (m, n) = crate::util::geo::merc_of(p.lon, p.lat);
                                let sp = Point::new(
                                    hw + ((m - self.app.cx) / self.app.scale) as f32,
                                    hh - ((n - self.app.cy) / self.app.scale) as f32,
                                );
                                let d = (pos.x - sp.x).hypot(pos.y - sp.y);
                                if d < best_d {
                                    best_d = d;
                                    best_seg = seg_idx;
                                    best_pt = pt_idx;
                                }
                            }
                        }

                        let mut items = vec![
                            crate::ContextMenuItem::Label(t.name.clone()),
                            crate::ContextMenuItem::Action(
                                t!("msg_0073").to_string(),
                                Message::CopyCoordinates(lat, lon),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0079").to_string(),
                                Message::AddWaypointAt(lon, lat),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0074").to_string(),
                                Message::OpenTrackProps(id),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0076").to_string(),
                                Message::OpenTrackList(id),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0431").to_string(),
                                Message::InspectTrack(id),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0077").to_string(),
                                Message::FitTrackById(id),
                            ),
                            crate::ContextMenuItem::Action(
                                t!("msg_0078").to_string(),
                                Message::SplitTrackAt(id, best_seg, best_pt),
                            ),
                            crate::ContextMenuItem::Separator,
                            crate::ContextMenuItem::Action(
                                t!("msg_0075").to_string(),
                                Message::DeleteTrackById(id),
                            ),
                        ];
                        crate::area::context_items(&mut items, t);
                        return Some(iced::widget::Action::publish(
                            Message::ShowContextMenu(self.app.global_cursor, items),
                        ));
                    }
                }

                // ============================================================
                // ПРИОРИТЕТ 5: пустое место
                // ============================================================
                let mut items = vec![
                    crate::ContextMenuItem::Action(
                        t!("msg_0073").to_string(),
                        Message::CopyCoordinates(lat, lon),
                    ),
                    crate::ContextMenuItem::Action(
                        t!("msg_0079").to_string(),
                        Message::AddWaypointAt(lon, lat),
                    ),
                ];
                // Preserve waypoint/track/Wiki priorities and all ordinary
                // background-map actions. Wikimapia is a read-only extension.
                if let Some(place) = super::wikimapia::hit_place(self.app, bounds, (mx, my)) {
                    items.insert(0, crate::ContextMenuItem::Label(wikimapia_menu_label(&place.name)));
                    items.push(crate::ContextMenuItem::Separator);
                    items.push(crate::ContextMenuItem::Action(
                        t!("wm_info").into(), Message::OpenWikimapiaInfo(place.id, place.name.clone()),
                    ));
                    items.push(crate::ContextMenuItem::Action(
                        t!("wm_open").into(), Message::OpenUrl(crate::wikimapia::place_url(place.id)),
                    ));
                }
                return Some(iced::widget::Action::publish(
                    Message::ShowContextMenu(self.app.global_cursor, items),
                ));
            }
        }

        // ============================================================
        // ЛЕВАЯ КНОПКА
        // ============================================================
        // MMB: pan from any tool without generating MapPressed (LMB).
        if let iced::Event::Mouse(
            iced::mouse::Event::ButtonPressed(iced::mouse::Button::Middle)
        ) = event {
            if let Some(pos) = cursor.position_in(bounds) {
                return Some(iced::widget::Action::publish(
                    Message::MapMiddlePressed(pos)
                ));
            }
        }

        if let iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) = event {
            if let Some(pos) = cursor.position_in(bounds) {
                return Some(iced::widget::Action::publish(Message::MapPressed(pos)));
            }
        }
        if let iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) = event {
            if let Some(pos) = cursor.position_in(bounds) {
                return Some(iced::widget::Action::publish(Message::MapReleased(pos)));
            }
        }

        None
    }
    
    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let app = self.app;
        let started = Instant::now();
        app.last_bounds.set(bounds.size());
        let mut rebuilt = false;

        let geom = if app.garmin.active {
            app.canvas_cache.draw(renderer,bounds.size(),|frame| {
                rebuilt = true;
                let garminimg::Rgb(r,g,b)=garminimg::SEARCH_BACKGROUND;
                frame.fill_rectangle(Point::ORIGIN,bounds.size(),Color::from_rgb8(r,g,b));
                if let (Some(rendered),Some(view))=(&app.garmin.frame,
                    crate::garmin_map::viewport(app.cx,app.cy,app.scale,bounds.size())) {
                    if let Some(previous)=app.garmin.underlay(view) {
                        if let Some(rect)=previous.rect(view) {
                            frame.draw_image(rect,canvas::Image::new(previous.image.clone()));
                        }
                    }
                    if let Some(rect)=rendered.rect(view) {
                        frame.draw_image(rect,canvas::Image::new(rendered.image.clone()));
                    }
                }
            })
        } else if let Some(source) = app.online_basemap() {
            app.osm_canvas_cache
                .draw(renderer, bounds.size(), |frame| {
                    rebuilt = true;
                    frame.fill_rectangle(
                        Point::ORIGIN,
                        bounds.size(),
                        Color::from_rgba8(38, 38, 42, 1.0),
                    );

                    let sz = bounds.size();
                    let (_z, tiles) = osm::visible_tiles(
                        app.cx, app.cy, app.scale,
                        sz.width as f64, sz.height as f64,
                        source.zoom_bounds(),
                    );
                    

                    for id in tiles {
                        let rect = osm::tile_screen_rect(
                            id,
                            app.cx,
                            app.cy,
                            app.scale,
                            sz.width as f64,
                            sz.height as f64,
                        );
                        if rect.x + rect.width < 0.0
                            || rect.y + rect.height < 0.0
                            || rect.x > bounds.width
                            || rect.y > bounds.height
                        {
                            continue;
                        }
                        match app.osm_cache.get(id) {
                            Some(Some(handle)) => {
                                frame.draw_image(rect, canvas::Image::new(handle));
                            }
                            Some(None) => {
                                frame.fill_rectangle(
                                    Point::new(rect.x, rect.y),
                                    Size::new(rect.width, rect.height),
                                    Color::from_rgba8(60, 40, 40, 1.0),
                                );
                            }
                            None => {
                                frame.fill_rectangle(
                                    Point::new(rect.x, rect.y),
                                    Size::new(rect.width, rect.height),
                                    Color::from_rgba8(45, 45, 50, 1.0),
                                );
                            }
                        }
                    }

                })
        } else {
            app.canvas_cache
                .draw(renderer, bounds.size(), |frame| {
                    rebuilt = true;
                    frame.fill_rectangle(
                        Point::ORIGIN,
                        bounds.size(),
                        Color::from_rgba8(38, 38, 42, 1.0),
                    );

                    let mut tile_cache = app.tile_handles.borrow_mut();
                    tile_cache.begin_view();
                    if let Some(layer) = app.layers.get(app.active) {
                        let g = &layer.georef;
                        let a = affine(g, app.cx, app.cy);
                        let ppm = (a.ax * a.ax + a.ay * a.ay).sqrt();
                        let r = app.scale * ppm;

                        if r > 1e-12 && !layer.levels.is_empty() {
                            let mut pick = layer.levels[0];
                            for &lv in &layer.levels {
                                if lv.1 * r >= 0.97 {
                                    pick = lv;
                                }
                            }
                            let (lidx, fx, fy) = pick;

                            let (lv_w, lv_h, lv_tx, lv_ty) = {
                                let ozf_r = layer.ozf.borrow();
                                let lv = &ozf_r.levels[lidx];
                                (lv.width, lv.height, lv.tiles_x, lv.tiles_y)
                            };

                            if lv_w > 0 && lv_h > 0 && lv_tx > 0 && lv_ty > 0 {
                                let hw_f = bounds.width as f64 / 2.0;
                                let hh_f = bounds.height as f64 / 2.0;
                                let det = a.ax * a.by - a.bx * a.ay;

                                if det.abs() > 1e-20 {
                                    let level_px_at = |sx: f64, sy: f64| -> (f64, f64) {
                                        let dx_m = (sx - hw_f) * app.scale;
                                        let dy_m = -(sy - hh_f) * app.scale;
                                        let px0 = a.x0 + a.ax * dx_m + a.bx * dy_m;
                                        let py0 = a.y0 + a.ay * dx_m + a.by * dy_m;
                                        (px0 * fx, py0 * fy)
                                    };
                                    let (px_c0, py_c0) = level_px_at(0.0, 0.0);
                                    let (px_c1, py_c1) =
                                        level_px_at(bounds.width as f64, bounds.height as f64);

                                    let px_lo = px_c0.min(px_c1).max(0.0);
                                    let px_hi = px_c0.max(px_c1).min(lv_w as f64);
                                    let py_lo = py_c0.min(py_c1).max(0.0);
                                    let py_hi = py_c0.max(py_c1).min(lv_h as f64);

                                    if px_hi > px_lo && py_hi > py_lo {
                                        let tile = ozf::TILE as f64;
                                        let tx0 = (px_lo / tile).floor() as u32;
                                        let ty0 = (py_lo / tile).floor() as u32;
                                        let tx1 = (((px_hi / tile).floor() as u32) + 1).min(lv_tx);
                                        let ty1 = (((py_hi / tile).floor() as u32) + 1).min(lv_ty);

                                        let inv_scale = 1.0 / app.scale;
                                        let to_screen = |px_l: f64, py_l: f64| -> (f32, f32) {
                                            let px0 = px_l / fx - a.x0;
                                            let py0 = py_l / fy - a.y0;
                                            let dx_m = (a.by * px0 - a.bx * py0) / det;
                                            let dy_m = (-a.ay * px0 + a.ax * py0) / det;
                                            (
                                                (hw_f + dx_m * inv_scale) as f32,
                                                (hh_f - dy_m * inv_scale) as f32,
                                            )
                                        };

                                        for ty in ty0..ty1 {
                                            for tx in tx0..tx1 {
                                                let (sx_tl, sy_tl) =
                                                    to_screen(tx as f64 * tile, ty as f64 * tile);
                                                let (sx_br, sy_br) = to_screen(
                                                    (tx as f64 + 1.0) * tile,
                                                    (ty as f64 + 1.0) * tile,
                                                );

                                                let rect = Rectangle {
                                                    x: sx_tl.min(sx_br),
                                                    y: sy_tl.min(sy_br),
                                                    width: (sx_br - sx_tl).abs(),
                                                    height: (sy_br - sy_tl).abs(),
                                                };

                                                if rect.width < 0.5 || rect.height < 0.5 {
                                                    continue;
                                                }
                                                if rect.x + rect.width < 0.0
                                                    || rect.y + rect.height < 0.0
                                                    || rect.x > bounds.width
                                                    || rect.y > bounds.height
                                                {
                                                    continue;
                                                }

                                                let key = (app.active, lidx, tx, ty);
                                                let cached = tile_cache.get(key);
                                                let handle_opt = match cached {
                                                    Some(h) => h,
                                                    None => {
                                                        if let Some(perf) = &app.perf {
                                                            perf.ozf_misses.set(perf.ozf_misses.get().saturating_add(1));
                                                        }
                                                        let rgba = layer
                                                            .ozf
                                                            .borrow_mut()
                                                            .tile_rgba(lidx, tx, ty)
                                                            .ok();
                                                        let h = rgba.map(|r| {
                                                            ImageHandle::from_rgba(
                                                                ozf::TILE as u32,
                                                                ozf::TILE as u32,
                                                                r,
                                                            )
                                                        });
                                                        tile_cache.insert(key, h.clone());
                                                        h
                                                    }
                                                };

                                                if let Some(handle) = handle_opt {
                                                    frame.draw_image(
                                                        rect,
                                                        canvas::Image::new(handle),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let evicted = tile_cache.finish_view();
                    if let Some(perf) = &app.perf {
                        perf.ozf_evictions.set(perf.ozf_evictions.get().saturating_add(evicted));
                    }
                })
        };

        app.last_geom_ms
            .set(started.elapsed().as_secs_f64() * 1000.0);
        if let Some(perf) = &app.perf {
            perf.map_calls.set(perf.map_calls.get().saturating_add(1));
            if rebuilt { perf.map_build.record(started.elapsed()); }
        }
        vec![geom]
    }
}

#[cfg(test)]
mod reference_point_context_tests {
    use super::*;

    #[test]
    fn grid_node_and_label_can_be_hit_separately() {
        let anchor = Point::new(150.0, 120.0);
        assert!(grid_node_hit_test(Point::new(158.0, 120.0), anchor, "H12", false));
        assert!(grid_node_hit_test(Point::new(170.0, 100.0), anchor, "H12", true));
        assert!(!grid_node_hit_test(Point::new(170.0, 100.0), anchor, "H12", false));
    }

    #[test]
    fn wiki_marker_and_label_are_both_clickable() {
        let anchor = Point::new(150.0, 120.0);
        assert!(super::super::waypoint_label::waypoint_label_hit_test(
            anchor, "Wiki place", Point::new(150.0, 126.0),
        ));
        let rect = super::super::waypoint_label::waypoint_label_bounds(anchor, "Wiki place");
        assert!(super::super::waypoint_label::waypoint_label_hit_test(
            anchor, "Wiki place", Point::new(rect.x + 2.0, rect.y + 2.0),
        ));
        assert!(!super::super::waypoint_label::waypoint_label_hit_test(
            anchor, "Wiki place", Point::new(0.0, 0.0),
        ));
    }

    #[test]
    fn wikimapia_menu_label_fits_standard_header() {
        assert_eq!(wikimapia_menu_label("Школа"), "Школа");
        let name = "Территория бывшего домостроительного комбината № 1";
        let label = wikimapia_menu_label(name);
        assert!(label.ends_with('…'));
        assert!(name.starts_with(label.trim_end_matches('…')));
        assert!(super::super::waypoint_label::waypoint_label_bounds(Point::ORIGIN, &label).width <= 200.0);
    }

    #[test]
    fn context_menu_preserves_reference_point_name_and_coordinates() {
        let items = reference_point_menu("H12", 54.945816, 83.084312);
        assert_eq!(items.len(), 3);
        match &items[2] {
            crate::ContextMenuItem::Action(_, Message::AddNamedWaypoint(name, lon, lat)) => {
                assert_eq!(name, "H12");
                assert_eq!((*lat, *lon), (54.945816, 83.084312));
            }
            other => panic!("Wrong menu action: {other:?}"),
        }
    }
}


/// Map credits are drawn above the DEM overlay and map objects, so the tint
/// cannot darken the basemap credit. Multiple credits share one bottom-right
/// corner and never overlap each other.
pub struct AttributionProgram<'a> {
    pub app: &'a App,
}

const DEM_ATTRIBUTION: &str = "Copernicus DEM GLO-30 © DLR / Airbus — EU / ESA";
const ONLINE_ATTR_HEIGHT: f32 = 20.0;
const ONLINE_ATTR_GAP: f32 = 2.0;

fn attribution_top(viewport_height: f32, row: usize) -> f32 {
    viewport_height - 4.0 - ONLINE_ATTR_HEIGHT
        - row as f32 * (ONLINE_ATTR_HEIGHT + ONLINE_ATTR_GAP)
}

fn attribution_rows(source: Option<BasemapSource>, dem_visible: bool) -> Vec<(&'static str, f32)> {
    let mut rows = Vec::new();
    match source {
        Some(BasemapSource::Sentinel2) => rows.push((
            "Sentinel-2 cloudless by EOX IT Services GmbH \
            (Contains modified Copernicus Sentinel data 2024) — CC BY 4.0",
            720.0,
        )),
        Some(BasemapSource::Esri) => rows.push((
            "Sources: Esri, DigitalGlobe, GeoEye, i-cubed, USDA FSA, USGS, \
            AEX, Getmapping, Aerogrid, IGN, IGP, swisstopo, and the GIS User Community",
            900.0,
        )),
        Some(BasemapSource::OpenTopoMap) => rows.push((
            "Map data: © OpenStreetMap contributors, SRTM | Map style: © OpenTopoMap, OpenTopoMap.cz (CC-BY-SA)",
            610.0,
        )),
        Some(BasemapSource::Osm) => rows.push((
            "© OpenStreetMap contributors, Tiles courtesy of Humanitarian OpenStreetMap Team",
            470.0,
        )),
        None => {},
    }
    if dem_visible {
        // The complete legally prescribed Copernicus notice is in README.md.
        rows.push((DEM_ATTRIBUTION, 315.0));
    }
    rows
}

impl<'a> canvas::Program<Message> for AttributionProgram<'a> {
    type State = ();

    fn draw(
        &self, _: &Self::State, renderer: &Renderer, _: &Theme,
        bounds: Rectangle, _: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let dem_visible = self.app.dem.visible(self.app.current_dem_view()).is_some();
        let mut rows = attribution_rows(self.app.online_basemap(), dem_visible);
        if self.app.garmin.active {
            if let Some(map) = &self.app.garmin.map {
                if map.liza_style {
                    rows.insert(0, ("Style: © Sergey Lvov — LizaAlert / Foxy Search", 300.0));
                }
                if map.osm_credit {
                    rows.insert(0, ("© OpenStreetMap contributors · openstreetmap.org/copyright", 395.0));
                }
            }
        }
        if self.app.wikimapia.enabled {
            rows.push(("© Wikimapia.org · CC BY-SA 3.0", 245.0));
        }
        let row_count = rows.len();
        let right = (bounds.width - 4.0).max(0.0);
        for (row, (text, target_width)) in rows.into_iter().enumerate() {
            // Basemap first (bottom), DEM second (above). With just one
            // attribution it occupies the normal bottom-right position.
            let y = attribution_top(bounds.height, row);
            if y < 0.0 || right <= 0.0 { continue; }
            let width = target_width.min((bounds.width - 8.0).max(0.0));
            frame.fill_rectangle(
                Point::new(right - width, y),
                Size::new(width, ONLINE_ATTR_HEIGHT),
                Color::from_rgba8(0, 0, 0, 0.6),
            );
            frame.fill_text(canvas::Text {
                content: text.to_string(),
                position: Point::new(right - 4.0, y + ONLINE_ATTR_HEIGHT / 2.0),
                color: Color::WHITE,
                size: iced::Pixels(11.0),
                align_x: iced::widget::text::Alignment::Right,
                align_y: iced::alignment::Vertical::Center,
                ..Default::default()
            });
        }
        if self.app.wikimapia.enabled {
            let status = self.app.wikimapia.status(crate::wikimapia::viewport(self.app),
                crate::i18n::current_lang(), crate::i18n::translate, crate::wikimapia::age_label);
            let width = 300.0_f32.min((bounds.width - 8.0).max(0.0));
            let y = attribution_top(bounds.height, row_count);
            if y >= 0.0 && width > 0.0 {
                frame.fill_rectangle(Point::new(right-width,y),Size::new(width,ONLINE_ATTR_HEIGHT),Color::from_rgba8(0,0,0,0.6));
                frame.fill_text(canvas::Text {content: status, position: Point::new(right-4.0,y+ONLINE_ATTR_HEIGHT/2.0),
                    color: Color::WHITE,size:iced::Pixels(11.0),align_x:iced::widget::text::Alignment::Right,
                    align_y:iced::alignment::Vertical::Center,..Default::default()});
            }
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod attribution_tests {
    use super::{
        attribution_rows, attribution_top, BasemapSource, DEM_ATTRIBUTION,
        ONLINE_ATTR_HEIGHT, ONLINE_ATTR_GAP,
    };

    #[test]
    fn map_attribution_combines_basemap_and_dem_without_replacement() {
        for source in BasemapSource::MENU {
            let rows = attribution_rows(Some(source), true);
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0].0, DEM_ATTRIBUTION);
            assert_eq!(rows[1].0, DEM_ATTRIBUTION);
            assert_eq!(attribution_rows(Some(source), false).len(), 1);
        }
        assert_eq!(attribution_rows(None, true).len(), 1);
        assert_eq!(attribution_rows(None, false).len(), 0);
        assert!(attribution_top(600.0, 1) + ONLINE_ATTR_HEIGHT + ONLINE_ATTR_GAP
            <= attribution_top(600.0, 0));
    }
}
