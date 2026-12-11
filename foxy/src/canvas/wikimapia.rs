//! Separate read-only canvases: never create tracks or intercept map events.
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};
use iced::widget::canvas::{self, Geometry, Path};
use crate::{App, Message};
use crate::wikimapia::Place;

fn project(app: &App, bounds: Rectangle, (x, y): (f64, f64)) -> Point {
    Point::new(
        (f64::from(bounds.width)/2.0+(x-app.cx)/app.scale) as f32,
        (f64::from(bounds.height)/2.0-(y-app.cy)/app.scale) as f32,
    )
}

fn drawable(app: &App, bounds: Rectangle, p: &Place) -> bool {
    let (w,s,e,n) = p.bounds;
    let tl = project(app, bounds, (w,n));
    let br = project(app, bounds, (e,s));
    br.x >= 0.0 && br.y >= 0.0 && tl.x <= bounds.width && tl.y <= bounds.height
        && (br.x-tl.x).max(br.y-tl.y) >= 4.0
}

/// Match drawing and hover hit testing, including minimum visible size and
/// the smallest bounding box for nested objects.
pub(super) fn hit_place<'a>(app: &'a App, bounds: Rectangle, world: (f64, f64)) -> Option<&'a Place> {
    app.wikimapia.places(crate::wikimapia::viewport(app), crate::i18n::current_lang()).iter().rev()
        .find(|p| drawable(app, bounds, p) && p.contains(world))
}

fn overlay_color(online: Option<crate::BasemapSource>, local_name: Option<&str>) -> [u8; 3] {
    if super::grid::is_satellite_basemap(online, local_name) { [255, 215, 0] }
    else { [255, 0, 0] }
}

pub struct WikimapiaProgram<'a> { pub app: &'a App }
impl canvas::Program<Message> for WikimapiaProgram<'_> {
    type State = ();
    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle,
        _: iced::mouse::Cursor) -> Vec<Geometry> {
        let app = self.app;
        if !app.wikimapia.enabled { return vec![]; }
        let view = crate::wikimapia::viewport(app);
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let [r,g,b] = overlay_color(app.online_basemap(), app.layers.get(app.active).map(|l| l.name.as_str()));
        for p in app.wikimapia.places(view, crate::i18n::current_lang()) {
            if !drawable(app, bounds, p) { continue; }
            let path = Path::new(|b| {
                b.move_to(project(app, bounds, p.polygon[0]));
                for &pt in &p.polygon[1..] { b.line_to(project(app, bounds, pt)); }
                b.close();
            });
            frame.fill(&path, Color::from_rgba8(r,g,b,0.07));
            frame.stroke(&path, canvas::Stroke::default()
                .with_color(Color::from_rgba8(r,g,b,0.95)).with_width(1.2));
        }
        vec![frame.into_geometry()]
    }
}

/// Shared map tooltip, above map/grid/tracks and without input interception.
/// Wikimapia keeps its existing priority when both sources overlap.
pub struct WikimapiaHoverProgram<'a> { pub app: &'a App }
impl canvas::Program<Message> for WikimapiaHoverProgram<'_> {
    type State = ();
    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle,
        _cursor: iced::mouse::Cursor) -> Vec<Geometry> {
        let app = self.app;
        if (!app.wikimapia.enabled && !app.garmin.active) || !app.map_cursor_inside || app.modal.is_some()
            || app.context_menu.is_some() || app.dragging || app.middle_panning
            || app.active_tool != crate::Tool::Pan || app.area_edit.is_some()
            || app.fullscreen_lists.has_gesture() || app.fullscreen_lists_contains(app.global_cursor) {
            return vec![];
        }
        let Some(pt) = app.cursor else { return vec![]; };
        if pt.x < 56.0 || pt.x > bounds.width || pt.y < 0.0 || pt.y > bounds.height { return vec![]; }
        let world = (app.cx+(f64::from(pt.x)-f64::from(bounds.width)/2.0)*app.scale,
            app.cy-(f64::from(pt.y)-f64::from(bounds.height)/2.0)*app.scale);
        // Dataset is drawn largest-first. Hit the topmost (smallest bounding
        // box) polygon, including a child building inside a larger site.
        let wiki_name = if app.wikimapia.enabled {
            hit_place(app,bounds,world).map(|p|p.name.as_str()).filter(|n|!n.trim().is_empty())
        } else {None};
        let name=wiki_name.or_else(|| {
            let view=crate::garmin_map::viewport(app.cx,app.cy,app.scale,bounds.size())?;
            app.garmin.feature_at(view,pt)
        });
        let Some(name)=name else {return vec![];};
        let max_width = (bounds.width-72.0).min(420.0);
        if max_width < 40.0 { return vec![]; }
        // Use the existing measured label width (14 px) to wrap long names.
        let measure = |s: &str| super::waypoint_label::waypoint_label_bounds(Point::ORIGIN,s).width;
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        for word in name.split_whitespace() {
            let candidate = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if measure(&candidate) <= max_width { line = candidate; continue; }
            if !line.is_empty() { lines.push(std::mem::take(&mut line)); }
            for ch in word.chars() {
                line.push(ch);
                if measure(&line) > max_width {
                    line.pop();
                    if !line.is_empty() { lines.push(std::mem::take(&mut line)); }
                    line.push(ch);
                }
            }
        }
        if !line.is_empty() { lines.push(line); }
        if lines.is_empty() { return vec![]; }
        let max_lines = ((bounds.height-86.0)/18.0).floor().max(0.0) as usize;
        if max_lines == 0 { return vec![]; }
        if lines.len() > max_lines {
            lines.truncate(max_lines);
            let last = lines.last_mut().unwrap();
            while !last.is_empty() && measure(&format!("{last}…")) > max_width { last.pop(); }
            last.push('…');
        }
        let width = lines.iter().map(|s| measure(s)).fold(40.0_f32,f32::max).min(max_width);
        let height = lines.len() as f32*18.0+8.0;
        let x = (pt.x+12.0).min(bounds.width-width-4.0).max(60.0);
        let y = if pt.y+16.0+height <= bounds.height-70.0 { pt.y+16.0 }
            else { (pt.y-height-8.0).max(4.0) };
        let mut frame = canvas::Frame::new(renderer,bounds.size());
        frame.fill_rectangle(Point::new(x,y), Size::new(width,height),Color::from_rgba8(0,0,0,0.88));
        for (i,line) in lines.into_iter().enumerate() {
            frame.fill_text(canvas::Text {content:line,
                position:Point::new(x+8.0,y+4.0+(i as f32+0.5)*18.0),color:Color::WHITE,
                size:iced::Pixels(14.0),align_x:iced::widget::text::Alignment::Left,
                align_y:iced::alignment::Vertical::Center,..Default::default()});
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BasemapSource;
    #[test]
    fn overlay_colors_follow_base_map() {
        assert_eq!(overlay_color(Some(BasemapSource::Osm),None),[255,0,0]);
        assert_eq!(overlay_color(Some(BasemapSource::OpenTopoMap),None),[255,0,0]);
        assert_eq!(overlay_color(Some(BasemapSource::Sentinel2),None),[255,215,0]);
        assert_eq!(overlay_color(Some(BasemapSource::Esri),None),[255,215,0]);
        assert_eq!(overlay_color(None,Some("Topo")),[255,0,0]);
        assert_eq!(overlay_color(None,Some("Satell")),[255,215,0]);
    }
}
