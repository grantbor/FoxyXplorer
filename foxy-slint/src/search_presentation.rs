//! Shared Slint result presentation for desktop and Android.
use crate::DesktopSearchRow;
use foxy_core::{global_search::{CoordinateHit, session_objects::Kind}, map::{MercatorView, xyz::Camera}};
use foxy_services::{global_search::{Results, ImgKind, ImgVisibility}, garmin_index::Ready};

fn declination_at(camera: Camera) -> f64 {
    let (lat, lon) = camera.lat_lon();
    let (year, ordinal) = foxy_services::calendar::local_today();
    declination::declination_deg(lat, lon, year, ordinal).unwrap_or(f64::NAN)
}

pub(crate) fn coordinate_for(query: &str, grid: Option<&grid::Grid>, camera: Camera) -> Option<CoordinateHit> {
    let view = camera.to_mercator()?;
    CoordinateHit::from_query(query, grid, declination_at(camera), (view.cx, view.cy))
}

pub(crate) fn result_camera(target: (f64, f64), scale: f64) -> Option<Camera> {
    let mut xyz = MercatorView { cx: target.0, cy: target.1, scale }.to_xyz()?;
    xyz.x = xyz.x.clamp(0.0, 1.0);
    xyz.y = xyz.y.clamp(0.0, 1.0);
    Camera::from_xyz_clamped_zoom(xyz)
}

fn row_kind(kind: Kind, english: bool) -> &'static str {
    match (kind, english) {
        (Kind::Waypoint, true) => "Waypoint", (Kind::Waypoint, false) => "Точка",
        (Kind::Track, true) => "Track", (Kind::Track, false) => "Трек",
        (Kind::Circle, true) => "Circle", (Kind::Circle, false) => "Окружность",
        (Kind::Polygon, true) => "Polygon", (Kind::Polygon, false) => "Полигон",
    }
}

fn class_label(id: &str, english: bool) -> &'static str {
    let (ru, en) = match id {
        "settlement" => ("Населённый пункт", "Settlement"),
        "neighbourhood" => ("Микрорайон", "Neighbourhood"),
        "road" => ("Дорога / улица", "Road / street"),
        "trail" => ("Тропа", "Trail"),
        "watercourse" => ("Водоток", "Watercourse"),
        "waterbody" => ("Водоём", "Water body"),
        "water_feature" => ("Водный объект", "Water feature"),
        "spring" => ("Родник", "Spring"),
        "wetland" => ("Болото", "Wetland"),
        "railway" => ("Железная дорога", "Railway"),
        "railway_station" => ("Ж/д станция", "Railway station"),
        "metro_station" => ("Станция метро", "Metro station"),
        "metro_entrance" => ("Вход в метро", "Metro entrance"),
        "transit_stop" => ("Остановка", "Transit stop"),
        "airport" => ("Аэропорт", "Airport"),
        "ferry" => ("Паром", "Ferry"),
        "transport" => ("Транспорт", "Transport"),
        "locality" => ("Урочище", "Locality"),
        "forest" => ("Лес", "Forest"),
        "terrain" => ("Рельеф", "Terrain"),
        "park" => ("Парк", "Park"),
        "bridge" => ("Мост", "Bridge"),
        "culvert" => ("Водопропускное сооружение", "Culvert"),
        "pipeline" => ("Трубопровод", "Pipeline"),
        "power_line" => ("Линия электропередачи", "Power line"),
        "building" => ("Здание", "Building"),
        "drinking_water" => ("Питьевая вода", "Drinking water"),
        "infrastructure" => ("Инфраструктура", "Infrastructure"),
        "medical" => ("Медицина", "Medical"),
        "emergency" => ("Экстренная служба", "Emergency service"),
        "fuel" => ("Заправка", "Fuel"),
        "service" => ("Услуги", "Service"),
        "religious" => ("Религиозный объект", "Religious site"),
        "monument" => ("Памятник", "Monument"),
        "cemetery" => ("Кладбище", "Cemetery"),
        "poi" => ("Ориентир", "POI"),
        "address" => ("Адрес", "Address"),
        "boundary" => ("Граница", "Boundary"),
        "map_background" => ("Фон карты", "Map background"),
        "unknown" => ("Неизвестный тип", "Unknown type"),
        _ => ("Объект", "Object"),
    };
    if english { en } else { ru }
}

// Keep the spectrum independent of the GUI. These are the exact opaque
// row surfaces in desktop.slint, including hovered rows.
pub(crate) fn distance_fields(metres: Option<f64>, english: bool) -> (slint::SharedString, slint::Color, slint::Color) {
    let Some(metres) = metres.filter(|m| m.is_finite() && *m >= 0.0) else {
        return ("".into(), slint::Color::default(), slint::Color::default());
    };
    let fraction = (metres.min(100_000.0) / 100_000.0) as f32;
    let color = |background: u8| {
        let [r,g,b] = foxy_core::measurement_color::measurement_color_u8(fraction, [background; 3]);
        slint::Color::from_rgb_u8(r,g,b)
    };
    (format!("{:.1} {}", metres / 1000.0, if english { "km" } else { "км" }).into(),
        color(250), color(32))
}

pub(crate) fn make_rows(results: &Results, revision: u64, english: bool, ready: Option<&Ready>, expanded: Option<usize>) -> Vec<DesktopSearchRow> {
    let revision = revision.to_string();
    if let Some(hit) = results.coordinate {
        let (distance, distance_light, distance_dark) = distance_fields(hit.distance_metres, english);
        let detail = if hit.target().is_some() { if english { "Coordinates" } else { "Координаты" } }
            else if english { "Coordinates · outside map" } else { "Координаты · вне карты" };
        return vec![DesktopSearchRow { title: hit.label().into(), detail: detail.into(),
            distance, distance_light, distance_dark, description: "".into(), category: "coordinates".into(),
            revision: revision.as_str().into(), row: 0, member: "".into(), expandable: false, expanded: false, navigable: hit.target().is_some(), can_fit: false }];
    }
    let mut rows: Vec<_> = results.session_rows.iter().enumerate().map(|(i, hit)| {
        let mut detail = row_kind(hit.kind, english).to_owned();
        if !hit.visible { detail.push_str(if english { " · hidden" } else { " · скрыт" }); }
        if hit.target.is_none() { detail.push_str(if english { " · no position" } else { " · нет координат" }); }
        let (distance, distance_light, distance_dark) = distance_fields(hit.distance_metres, english);
        let category = match hit.kind {
            Kind::Waypoint => "waypoint",
            Kind::Track => "track",
            Kind::Circle => "circle",
            Kind::Polygon => "polygon",
        };
        DesktopSearchRow { title: hit.name.as_str().into(), detail: detail.into(),
            distance, distance_light, distance_dark, category: category.into(),
            description: hit.description.as_deref().unwrap_or("").into(),
            revision: revision.as_str().into(), row: i as i32, member: "".into(), expandable: false, expanded: false, navigable: hit.target.is_some(), can_fit: hit.can_fit() }
    }).collect();
    let Some(ready) = ready else { return rows; };
    let index = &ready.index;
    for (i, result) in results.rows.iter().enumerate() {
        let row = (results.session_rows.len() + i) as i32;
        let Some(entry) = index.entries().get(result.group.representative) else { continue; };
        let Some(name) = index.names().get(entry.name_id as usize) else { continue; };
        let shape = matches!(entry.kind, ImgKind::Line | ImgKind::Polygon);
        let category = entry.object_class(results.family).id();
        let mut detail = if result.collection { if english { "Culverts" } else { "Водопропускные сооружения" } }
            else { class_label(category, english) }.to_owned();
        let (distance, distance_light, distance_dark) = distance_fields(result.navigation.distance_metres, english);
        if shape && !result.collection && !distance.as_str().is_empty() { detail.push_str(if english { " · to anchor" } else { " · до метки" }); }
        if result.navigation.visibility == ImgVisibility::Visible { detail.push_str(if english { " · in view" } else { " · на экране" }); }
        if result.collection { detail.push_str(&format!(" · {}: {}", if english { "Objects" } else { "Объектов" }, result.group.members.len())); }
        let [w,s,e,n] = result.group.bounds;
        let can_fit = !result.collection && (w < e || s < n) && result.group.members.iter().any(|&id|
            index.entries().get(id).is_some_and(|entry| matches!(entry.kind, ImgKind::Line | ImgKind::Polygon)));
        let is_expanded = result.collection && expanded == Some(row as usize);
        rows.push(DesktopSearchRow { title: name.text.as_str().into(), detail: detail.into(),
            distance, distance_light, distance_dark, description: "".into(), category: category.into(),
            revision: revision.as_str().into(), row, member: "".into(), expandable: result.collection,
            expanded: is_expanded, navigable: true, can_fit });
        if is_expanded {
            for &id in &result.group.members {
                let Some(entry) = index.entries().get(id) else { continue; };
                let Some(name) = index.names().get(entry.name_id as usize) else { continue; };
                let category = entry.object_class(results.family).id();
                let detail = format!("{} · {:.6}, {:.6}", class_label(category, english),
                    entry.position.latitude(), entry.position.longitude());
                rows.push(DesktopSearchRow { title: name.text.as_str().into(), detail: detail.into(),
                    distance: "".into(), distance_light: slint::Color::default(), distance_dark: slint::Color::default(),
                    description: "".into(), category: category.into(),
                    revision: revision.as_str().into(), row, member: id.to_string().into(), expandable: false,
                    expanded: false, navigable: true, can_fit: false });
            }
        }
    }
    rows
}
