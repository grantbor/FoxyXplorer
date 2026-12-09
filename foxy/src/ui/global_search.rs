use crate::{App,Message,t};
use crate::global_search::{CoordinateHit,MIN_CHARS,session_objects::{Hit,Kind as SessionKind}};
use garminimg::index::{classification::ObjectClass, ranking::Visibility};
use iced::{Alignment,Color,Element,Length,Theme};
use iced::widget::{button,column,container,row,scrollable,text,text_input};

fn class_label(class:ObjectClass)->&'static str {
    use ObjectClass::*;
    let key=match class {
        Settlement=>"search_class_settlement", Neighbourhood=>"search_class_neighbourhood",
        Road=>"search_class_road", Trail=>"search_class_trail", Watercourse=>"search_class_watercourse",
        Waterbody=>"search_class_waterbody", WaterFeature=>"search_class_water_feature", Spring=>"search_class_spring",
        Wetland=>"search_class_wetland", Railway=>"search_class_railway", RailwayStation=>"search_class_railway_station",
        MetroStation=>"search_class_metro_station", MetroEntrance=>"search_class_metro_entrance", TransitStop=>"search_class_transit_stop",
        Airport=>"search_class_airport", Ferry=>"search_class_ferry", Transport=>"search_class_transport",
        Locality=>"search_class_locality", Forest=>"search_class_forest", Terrain=>"search_class_terrain", Park=>"search_class_park",
        Bridge=>"search_class_bridge", Culvert=>"search_class_culvert", Pipeline=>"search_class_pipeline", PowerLine=>"search_class_power_line",
        Building=>"search_class_building", DrinkingWater=>"search_class_drinking_water", Infrastructure=>"search_class_infrastructure",
        Medical=>"search_class_medical", Emergency=>"search_class_emergency", Fuel=>"search_class_fuel", Service=>"search_class_service",
        Religious=>"search_class_religious", Monument=>"search_class_monument", Cemetery=>"search_class_cemetery", Poi=>"search_class_poi",
        Address=>"search_class_address", Boundary=>"search_class_boundary", MapBackground=>"search_class_map_background", Unknown=>"search_class_unknown",
    };
    crate::i18n::translate(key)
}
// Use exactly the existing sidebar and area tool icons for live objects.
fn session_style(kind:SessionKind)->(&'static [u8],&'static str) {
    use lucide_iced::bytes;
    match kind {
        SessionKind::Waypoint=>(bytes::LAYOUT_GRID_CIRCLES,t!("search_source_waypoint")),
        SessionKind::Track=>(bytes::AUDIO_WAVEFORM,t!("search_source_track")),
        SessionKind::Circle=>(bytes::RADIUS,t!("search_source_circle")),
        SessionKind::Polygon=>(bytes::PENTAGON,t!("search_source_polygon")),
    }
}

// Theme-aware SVG icons, from the same existing Lucide set as the toolbar.
// Use class-specific icons where the distinction is useful in map work.
fn class_icon(class:ObjectClass)->&'static [u8] {
    use ObjectClass::*;
    use lucide_iced::bytes;
    match class {
        Settlement | Neighbourhood => bytes::HOUSE,
        Road => bytes::ROUTE,
        Trail => bytes::FOOTPRINTS,
        Watercourse | Waterbody | Wetland => bytes::WAVES_HORIZONTAL,
        WaterFeature | Spring | DrinkingWater => bytes::DROPLET,
        Railway | RailwayStation | MetroStation | MetroEntrance => bytes::TRAIN_FRONT,
        TransitStop | Transport => bytes::BUS,
        Airport => bytes::PLANE,
        Ferry => bytes::SHIP,
        Forest | Park => bytes::TREES,
        Locality | Terrain => bytes::MOUNTAIN,
        Bridge | Infrastructure => bytes::CONSTRUCTION,
        Culvert | Pipeline => bytes::WRENCH,
        PowerLine => bytes::ZAP,
        Building => bytes::BUILDING,
        Medical | Emergency => bytes::CROSS,
        Fuel => bytes::FUEL,
        Service => bytes::STORE,
        Religious => bytes::CHURCH,
        Monument => bytes::LANDMARK,
        Cemetery | Poi | Address | Unknown => bytes::MAP_PIN,
        Boundary | MapBackground => bytes::MAP,
    }
}
fn short_text(value:&str)->String {
    let mut s:String=value.chars().take(180).collect();
    if s.len()<value.len() { s.push('\u{2026}'); } s
}

// Use the same surface as the HDOP table, not the much lighter/darker
// generated secondary-button palette. Keep it stable even on hover.
fn result_row_color(theme:&Theme)->Color {
    theme.extended_palette().background.base.color
}

fn result_background(theme:&Theme)->container::Style {
    let palette=theme.extended_palette();
    container::Style {
        background:Some(result_row_color(theme).into()),
        text_color:Some(palette.background.base.text),
        border:iced::Border {color:palette.background.strong.color,width:1.0,
            radius:crate::ui::styles::border_radius().into()},
        ..Default::default()
    }
}

// Share the saturated HDOP spectrum. Distances are in metres, but the
// scale ends at 100 km.
fn distance_color(metres:f64,background:Color)->Option<Color> {
    if !metres.is_finite() || metres<0.0 {return None;}
    Some(crate::ui::styles::measurement_color((metres.min(100_000.0)/100_000.0) as f32,background))
}

fn result_distance_color(metres:f64,theme:&Theme)->Option<Color> {
    distance_color(metres,result_row_color(theme))
}

fn result_subtitle(class:&str,distance:Option<f64>,suffix:String,theme:&Theme)->Element<'static,Message> {
    // Use ordinary Text::color just as the track-point table does, rather
    // than a separately shaped rich-text span. Keep the number and its
    // separator together, allowing long subtitles to wrap between fields.
    let mut fields=row![text(class.to_owned()).size(12)].spacing(3);
    if let Some((metres,color))=distance.and_then(|m|result_distance_color(m,theme).map(|c|(m,c))) {
        fields=fields.push(row![text("|").size(12),
            text(format!("{:.1} {}",metres/1000.0,t!("msg_0259"))).size(12).color(color)]
            .spacing(3));
    }
    if !suffix.is_empty() { fields=fields.push(text(suffix.trim_start().to_owned()).size(12)); }
    fields.width(Length::Fill).wrap().into()
}

fn result_button(theme:&Theme,status:button::Status)->button::Style {
    let mut style=crate::ui::styles::button(theme,status);
    let palette=theme.extended_palette();
    // A hover/press must not replace the known surface under the numbers.
    // Indicate interaction by a border instead of a different fill.
    style.background=None;
    style.text_color=palette.background.base.text;
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            style.border.color=palette.primary.base.color;
            style.border.width=if matches!(status,button::Status::Pressed) {2.0} else {1.0};
        }
        button::Status::Disabled => {style.text_color.a *= 0.5;}
        button::Status::Active => {}
    }
    style
}

fn rgba_hex(color:Color)->String {
    let channel=|v:f32|(v.clamp(0.0,1.0)*255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}{:02X}",channel(color.r),channel(color.g),channel(color.b),channel(color.a))
}

// Print the actual values supplied to the result text widgets, not an
// independently chosen palette. Only called for completed queries in --perf
// mode. Include both sources and their nearest/farthest displayed results.
pub(crate) fn report_search_distance_colors(theme:&Theme,results:&crate::global_search::Results) {
    let old_bg=theme.extended_palette().secondary.base.color;
    let bg=result_row_color(theme);
    eprintln!("[perf] search colors: theme={theme:?} row={} former_row={}",rgba_hex(bg),rgba_hex(old_bg));
    let report=|source:&str,values:Vec<(usize,f64)>| {
        let mut sample:Vec<_>=values.iter().take(3).copied().collect();
        if let Some(min)=values.iter().min_by(|a,b|a.1.total_cmp(&b.1)) {sample.push(*min);}
        if let Some(max)=values.iter().max_by(|a,b|a.1.total_cmp(&b.1)) {sample.push(*max);}
        sample.sort_unstable_by_key(|pair|pair.0);
        sample.dedup_by_key(|pair|pair.0);
        for (row,metres) in sample {
            if let Some(color)=result_distance_color(metres,theme) {
                let old=distance_color(metres,old_bg).unwrap_or(color);
                eprintln!("[perf] search color: {source} row={} distance_m={metres:.3} shown_km={:.1} rgba={} contrast={:.3} former_rgba={}",
                    row+1,metres/1000.0,rgba_hex(color),crate::ui::styles::text_contrast(color,bg),rgba_hex(old));
            }
        }
    };
    let valid=|v:f64|v.is_finite() && v>=0.0;
    report("coordinate",results.coordinate.iter().filter_map(|hit|
        hit.distance_metres.filter(|m|valid(*m)).map(|m|(0,m))).collect());
    report("session",results.session_rows.iter().enumerate().filter_map(|(i,hit)|
        hit.distance_metres.filter(|m|valid(*m)).map(|m|(i,m))).collect());
    report("img",results.rows.iter().enumerate().filter_map(|(i,hit)|
        hit.navigation.distance_metres.filter(|m|valid(*m)).map(|m|(i+results.session_rows.len(),m))).collect());
}

impl App {
    pub(crate) fn view_global_search(&self,narrow:bool)->Element<'_,Message> {
        let enabled=self.global_search_allowed();
        let mut pad=crate::ui::styles::input_padding();
        pad.right += 22.0;
        let mut input=text_input(t!("global_search_placeholder"),&self.global_search.query)
            .width(Length::Fixed(if narrow {345.0} else {410.0}))
            .size(12).padding(pad)
            .line_height(iced::widget::text::LineHeight::Absolute(iced::Pixels(16.0)))
            .style(crate::ui::styles::text_input);
        if enabled { input=input.on_input(Message::GlobalSearchChanged); }
        let has_clear=enabled && !self.global_search.query.is_empty();
        Element::new(crate::widgets::search_dropdown::Dropdown {
            input:input.into(), clear:crate::ui::controls::search_clear_button(has_clear,
                Message::GlobalSearchChanged(String::new())), has_clear,
            content:self.view_global_search_popup(),revision:self.global_search.revision,open:self.global_search.open,enabled,
        })
    }

    fn view_session_result<'a>(&self,hit:&'a Hit,i:usize)->Element<'a,Message> {
        let revision=self.global_search.revision;
        let (icon,class)=session_style(hit.kind);
        let mut suffix=String::new();
        if !hit.visible {suffix.push_str(" | ");suffix.push_str(t!("global_search_session_hidden"));}
        if hit.target.is_none() {suffix.push_str(" | ");suffix.push_str(t!("global_search_session_no_position"));}
        let subtitle=result_subtitle(class,hit.distance_metres,suffix,&self.theme);
        let mut content=column![text(short_text(&hit.name)).size(14),subtitle]
            .spacing(2).width(Length::Fill);
        if let Some(description)=&hit.description {
            content=content.push(text(format!("{}: {}",t!("global_search_matched_description"),description)).size(12));
        }
        let line=row![lucide_iced::themed_icon(icon,20.0),content].align_y(Alignment::Center)
            .spacing(8).width(Length::Fill);
        let mut main=button(line).width(Length::Fill).padding([5,8]).style(result_button);
        if hit.target.is_some() {main=main.on_press(Message::GlobalSearchSelect(revision,i,None));}
        let mut result_row=row![main].align_y(Alignment::Center).width(Length::Fill);
        if hit.can_fit() {
            let fit=button(lucide_iced::themed_icon(lucide_iced::bytes::SCAN_EYE,20.0))
                .padding(6).style(result_button).on_press(Message::GlobalSearchFit(revision,i));
            result_row=result_row.push(crate::ui::controls::with_tooltip(fit,t!("global_search_fit_object")));
        }
        container(result_row).width(Length::Fill).padding([0,2]).style(result_background).into()
    }

    fn view_coordinate_result(&self,hit:&CoordinateHit)->Element<'_,Message> {
        let can_navigate=hit.target().is_some();
        let suffix=if can_navigate {String::new()} else {
            format!("| {}",t!("global_search_coordinate_outside_map"))
        };
        let subtitle=result_subtitle(t!("search_source_coordinate"),hit.distance_metres,suffix,&self.theme);
        let content=column![text(hit.label()).size(14),subtitle].spacing(2).width(Length::Fill);
        let line=row![lucide_iced::themed_icon(lucide_iced::bytes::MAP_PIN,20.0),content]
            .align_y(Alignment::Center).spacing(8).width(Length::Fill);
        let mut main=button(line).width(Length::Fill).padding([5,8]).style(result_button);
        if can_navigate {main=main.on_press(Message::GlobalSearchSelect(self.global_search.revision,0,None));}
        container(row![main].width(Length::Fill)).width(Length::Fill).padding([0,2])
            .style(result_background).into()
    }

    fn view_global_search_popup(&self)->Element<'_,Message> {
        let state=&self.global_search;
        let mut header=column![].spacing(3);
        let mut list=column![].spacing(3);
        if state.query.trim().chars().take(MIN_CHARS).count()<MIN_CHARS {
            header=header.push(text(t!("global_search_hint")).size(13));
        } else if state.error {
            header=header.push(text(t!("global_search_error")).size(13));
        } else if let Some(hit)=state.results.as_ref().and_then(|r|r.coordinate.as_ref()) {
            // A coordinate is independent of IMG availability or progress.
            header=header.push(text(crate::tf!("global_search_count",shown=1,total=1)).size(13));
            list=list.push(self.view_coordinate_result(hit));
        } else if let Some(results)=&state.results {
            if results.img_error || self.garmin.search.failed() {
                header=header.push(text(t!("garmin_index_error")).size(12));
            } else if self.garmin.search.ready.is_none() && (self.garmin.is_opening() || self.garmin.map.is_some()) {
                header=header.push(text(t!("garmin_index_preparing")).size(12));
            }
            if results.total==0 { header=header.push(text(t!("global_search_empty")).size(13)); }
            else {
                header=header.push(text(crate::tf!("global_search_count", shown=results.shown(),total=results.total)).size(13));
                if !results.grouped {
                    header=header.push(text(t!("global_search_broad")).size(12));
                }
                if results.shown()<results.total {
                    header=header.push(text(t!("global_search_refine")).size(12));
                }
                for (i,hit) in results.session_rows.iter().enumerate() {
                    list=list.push(self.view_session_result(hit,i));
                }
                if let Some(ready)=&self.garmin.search.ready {
                    let index=&ready.index;
                    for (img_i,result) in results.rows.iter().enumerate() {
                        let i=results.session_rows.len()+img_i;
                        let group=&result.group;
                        let Some(entry)=index.entries().get(group.representative) else { continue; };
                        let name=&index.names()[entry.name_id as usize].text;
                        let object_class = entry.object_class(results.family);
                        let class = if result.collection { t!("global_search_culvert_collection") }
                            else { class_label(object_class) };
                        let mut suffix=String::new();
                        // Report the distance to the actual navigation target,
                        // not the lower bound used by coarse rectangle ranking.
                        let shape=matches!(entry.kind,garminimg::Kind::Line | garminimg::Kind::Polygon);
                        if shape && !result.collection && result.navigation.distance_metres.is_some_and(|m|m.is_finite() && m>=0.0) {
                            suffix.push(' '); suffix.push_str(t!("global_search_to_anchor"));
                        }
                        if result.navigation.visibility==Visibility::Visible {
                            suffix.push_str(" | "); suffix.push_str(t!("global_search_visible"));
                        }
                        if result.collection {
                            suffix.push_str(" | ");
                            suffix.push_str(&crate::tf!("global_search_collection_count",count=group.members.len()));
                        }
                        let subtitle=result_subtitle(class,result.navigation.distance_metres,suffix,&self.theme);
                        let content=column![text(short_text(name)).size(14),subtitle]
                            .spacing(2).width(Length::Fill);
                        let line=row![lucide_iced::themed_icon(class_icon(object_class),20.0),content]
                            .align_y(Alignment::Center).spacing(8).width(Length::Fill);
                        let action=if result.collection { Message::GlobalSearchExpand(state.revision,i) }
                            else { Message::GlobalSearchSelect(state.revision,i,None) };
                        let main=button(line).width(Length::Fill).padding([5,8])
                            .style(result_button).on_press(action);
                        let mut result_row=row![main].align_y(Alignment::Center).width(Length::Fill);
                        if result.collection {
                            let expanded=state.expanded==Some(i);
                            let icon=if expanded { lucide_iced::bytes::CIRCLE_CHEVRON_UP }
                                else { lucide_iced::bytes::CIRCLE_CHEVRON_DOWN };
                            let tip=if expanded { t!("global_search_collapse") } else { t!("global_search_expand") };
                            let control=button(lucide_iced::themed_icon(icon,20.0)).padding(6)
                                .style(result_button).on_press(Message::GlobalSearchExpand(state.revision,i));
                            result_row=result_row.push(crate::ui::controls::with_tooltip(control,tip));
                        } else {
                            let [w,s,e,n]=group.bounds;
                            if (w<e || s<n) && group.members.iter().any(|&id|
                                matches!(index.entries()[id].kind,garminimg::Kind::Line | garminimg::Kind::Polygon)) {
                                let fit=button(lucide_iced::themed_icon(lucide_iced::bytes::SCAN_EYE,20.0))
                                    .padding(6).style(result_button).on_press(Message::GlobalSearchFit(state.revision,i));
                                result_row=result_row.push(crate::ui::controls::with_tooltip(fit,t!("global_search_fit_object")));
                            }
                        }
                        // A shared background makes the action part of the row,
                        // but the sibling buttons have independent hit targets.
                        list=list.push(container(result_row).width(Length::Fill).padding([0,2])
                            .style(result_background));
                        if result.collection && state.expanded==Some(i) {
                            for &id in &group.members {
                                let Some(member)=index.entries().get(id) else {continue;};
                                let name=&index.names()[member.name_id as usize].text;
                                let label=format!("{} | {}\n{:.6}, {:.6}",short_text(name),class_label(member.object_class(results.family)),
                                    member.position.latitude(),member.position.longitude());
                                let content=row![lucide_iced::themed_icon(class_icon(member.object_class(results.family)),16.0),
                                    text(label).size(12).width(Length::Fill)].spacing(8).align_y(Alignment::Center);
                                list=list.push(container(button(content).width(Length::Fill)
                                    .padding([4,8]).style(crate::ui::styles::button)
                                    .on_press(Message::GlobalSearchSelect(state.revision,i,Some(id))))
                                    .padding([0,24]).width(Length::Fill));
                            }
                        }
                    }
                }
            }
        } else {
            header=header.push(text(t!("global_search_running")).size(13));
        }
        // Dropdown::diff resets the entire popup subtree when the query
        // revision changes; expansion within a revision retains the offset.
        let results_list=scrollable(list).width(Length::Fill).height(Length::Shrink)
            .spacing(4.0);
        let content=column![header,results_list].spacing(6);
        container(content).width(Length::Fill).max_height(440.0).padding(8)
            .style(|theme:&Theme| {
                let p=theme.extended_palette();
                container::Style {background:Some(p.background.base.color.into()),text_color:Some(p.background.base.text),
                    border:iced::Border {color:p.background.strong.color,width:1.0,radius:4.0.into()},..Default::default()}
            }).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_spectrum_endpoints_interpolation_and_saturation() {
        for background in [Color::WHITE,Color::BLACK,Color::from_rgb8(48,52,70)] {
            let color=|fraction| Some(crate::ui::styles::measurement_color(fraction,background));
            assert_eq!(distance_color(0.0,background),color(0.0));
            assert_eq!(distance_color(50_000.0,background),color(0.5));
            assert_eq!(distance_color(75_000.0,background),color(0.75));
            assert_eq!(distance_color(100_000.0,background),color(1.0));
            assert_eq!(distance_color(900_000.0,background),color(1.0));
            let intermediate=distance_color(25_000.0,background);
            assert_eq!(intermediate,color(0.25));
            assert!(intermediate!=color(0.0) && intermediate!=color(0.5));
            for invalid in [-1.0,f64::NAN,f64::INFINITY] {
                assert_eq!(distance_color(invalid,background),None);
            }
        }
    }

    #[test]
    fn search_distance_palette_report() {
        for theme in Theme::ALL.iter() {
            let palette=theme.extended_palette();
            let bg=result_row_color(theme);
            let old_bg=palette.secondary.base.color;
            assert_eq!(bg,palette.background.base.color);
            assert_eq!(result_background(theme).background,Some(iced::Background::Color(bg)));
            for status in [button::Status::Active,button::Status::Hovered,button::Status::Pressed,button::Status::Disabled] {
                assert!(result_button(theme,status).background.is_none(),"{theme:?}, {status:?}");
            }
            println!("theme={theme:?} row={} former_row={}",rgba_hex(bg),rgba_hex(old_bg));
            for km in [0.0,1.0,10.0,25.0,50.0,75.0,100.0,250.0] {
                let color=result_distance_color(km*1000.0,theme).unwrap();
                let old=distance_color(km*1000.0,old_bg).unwrap();
                let contrast=crate::ui::styles::text_contrast(color,bg);
                println!("  {km:6.1} km  rgba={}  contrast={contrast:.3}  former_rgba={}",rgba_hex(color),rgba_hex(old));
                assert_eq!(color.a,1.0);
                assert!(contrast>=4.499,"{theme:?}, {km} km: {color:?}");
            }
            assert_eq!(result_distance_color(100_000.0,theme),result_distance_color(250_000.0,theme));
        }
    }

    #[test]
    fn dark_search_matches_table_surface_and_keeps_vivid_endpoints() {
        let theme=Theme::CatppuccinFrappe;
        let green=result_distance_color(0.0,&theme).unwrap();
        let red=result_distance_color(100_000.0,&theme).unwrap();
        // Independent expected green and a red hue/brightness bound. This
        // catches a regression to the medium-grey secondary-button surface.
        assert_eq!(green,Color::from_rgb8(0,220,64));
        assert!(red.r>=0.99 && red.g<0.55 && red.b<0.55,"{red:?}");
        assert_eq!(rgba_hex(green),"#00DC40FF");
    }

}
