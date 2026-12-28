//! A5.13: FoxySync with a SAF-backed mirror and coordinator auto-import. Shared raster and grid adapters are
//! the same as the desktop; Android provides document access and the shell.
#![cfg(target_os = "android")]

#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_ozf.rs"]
mod desktop_ozf;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_tiles.rs"]
mod desktop_tiles;
#[path = "../../foxy-slint/src/desktop_dem.rs"]
mod desktop_dem;
#[path = "../../foxy-slint/src/desktop_utm.rs"]
mod desktop_utm;
#[path = "../../foxy-slint/src/map_scale.rs"]
mod map_scale;
#[path = "../../foxy-slint/src/desktop_wikimapia.rs"]
mod desktop_wikimapia;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_view.rs"]
mod desktop_view;
// Shared native image adapter, including worker-facing image caching.
// The DesktopTile/DesktopWindow aliases below are its Android row/window.
#[path = "../../foxy-slint/src/desktop_selection_layer.rs"]
mod desktop_selection_layer;
#[allow(dead_code, unused_imports)]
#[path = "../../foxy-slint/src/map.rs"]
mod map;
#[path = "../../foxy-slint/src/map_grid.rs"]
mod map_grid;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/tile_cache.rs"]
mod tile_cache;

#[allow(dead_code)]
#[path = "../../foxy-slint/src/geometry.rs"]
mod geometry;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/geometry_tiles.rs"]
mod geometry_tiles;

mod document;
mod geo_layer;
mod mobile_area_labels;
mod mobile_history;
mod geodata;
mod img_view;
mod kit;
mod mobile;
mod mobile_export;
mod mobile_wpt;
mod mobile_upload;
mod mobile_foxydrop;
mod mobile_foxysync;
mod mobile_lists;
mod mobile_map_pick;
mod mobile_properties;
mod mobile_cleanup;
mod mobile_drawing;
mod mobile_geometry_edit;
mod mobile_gestures;
mod mobile_search;
#[path = "../../foxy-slint/src/search_presentation.rs"]
mod search_presentation;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_cleanup.rs"]
mod desktop_cleanup;
mod session;
mod settings;
use map::{Camera, Viewport};
use mobile::{Action, Mobile};
use mobile_lists::ListAction;
use mobile_gestures::{MapGestureGate, MapEdit};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

// These adapters only use the generated image/label rows and the raster
// progress fields. They have no dependency on the desktop application.
type DesktopTile = TileView;
type DesktopGridLabel = GridLabel;
type DesktopWindow = AndroidWindow;

const START_LAT: f64 = 55.016576;
const START_LON: f64 = 82.946311;
const START_ZOOM: f64 = 13.0;

slint::slint! {
    #[edition = "1.19"]
    import { Button, ScrollView, ListView, LineEdit, ComboBox, Slider, Palette } from "std-widgets.slint";
    import { MobileTheme } from "ui/theme.slint";
    import { MobilePropertyForm, MobilePropertyState, MobileSwatch } from "ui/properties.slint";
    export { MobilePropertyState, MobileSwatch }
    import { AreaInfo, DesktopAreaInfo } from "../foxy-slint/ui/area-info.slint";
    export { DesktopAreaInfo }
    import { SearchCategoryIcon } from "../foxy-slint/ui/search-icons.slint";
    import { MapScaleBar } from "../foxy-slint/ui/map-scale.slint";

    export struct TileView {
        left: float, top: float, tile-width: float, tile-height: float, picture: image,
    }
    export struct DesktopDemTick { fraction: float, text: string, }
    export struct GridLabel {
        left: float, top: float, label-width: float, label-height: float, text: string,
    }
    export struct DesktopSearchRow {
        title: string,
        detail: string,
        distance: string,
        distance-light: color,
        distance-dark: color,
        description: string,
        category: string,
        revision: string,
        row: int,
        member: string,
        expandable: bool,
        expanded: bool,
        navigable: bool,
        can-fit: bool,
    }
    export struct WikiLabel {
        anchor-x: float, anchor-y: float, name: string,
    }

    export struct GeoLabel {
        anchor-x: float, anchor-y: float, name: string, background: color, foreground: color, selected: bool,
        arrow-angle: float,
    }

    component MapWaypointLabel inherits Rectangle {
        in property <GeoLabel> waypoint;
        x: root.waypoint.anchor-x * 1px; y: root.waypoint.anchor-y * 1px;
        width: 0px; height: 0px;
        if root.waypoint.selected : Rectangle {
            x: -8px; y: -8px; width: 16px; height: 16px;
            border-radius: 8px; background: white;
        }
        Rectangle {
            x: -5px; y: -5px; width: 10px; height: 10px;
            border-radius: 5px; border-width: 1px; border-color: #333;
            background: root.waypoint.background;
        }
        if root.waypoint.name != "" : Rectangle {
            x: -0.5px; y: -16px; height: 11px; width: 1px; background: #555;
        }
        if root.waypoint.name != "" : Rectangle {
            y: -40px; x: -self.width / 2;
            width: max(40px, min(240px, geo-text.preferred-width + 16px));
            height: 24px;
            border-radius: 3px; border-color: #555; border-width: 1px;
            background: root.waypoint.background;
            if root.waypoint.selected : Rectangle {
                x: -3px; y: -3px; width: parent.width + 6px; height: parent.height + 6px;
                background: transparent; border-width: 3px; border-color: white; border-radius: 5px;
            }
            geo-text := Text {
                x: 8px; width: parent.width - 16px; height: parent.height;
                text: root.waypoint.name; font-size: 13px; overflow: elide;
                color: root.waypoint.foreground; horizontal-alignment: center; vertical-alignment: center;
            }
        }
        if root.waypoint.arrow-angle >= 0 : Image {
            x: -32px; y: -32px; width: 64px; height: 64px;
            source: @image-url("../foxy-slint/ui/icons/wpt-azimuth-halo.svg");
            colorize: white;
            transform-rotation: root.waypoint.arrow-angle * 1deg;
        }
        if root.waypoint.arrow-angle >= 0 : Image {
            x: -32px; y: -32px; width: 64px; height: 64px;
            source: @image-url("../foxy-slint/ui/icons/wpt-azimuth.svg");
            transform-rotation: root.waypoint.arrow-angle * 1deg;
        }
    }

    export struct DrawMarker { x: float, y: float }
    export struct EditMarker { x: float, y: float, kind: int }
    export struct DrawLabel {
        left: float, top: float, label-width: float, label-height: float, text: string, total: bool,
    }

    export struct GeoListRow {
        key: string, name: string, detail: string, metric: string,
        marker: color, shown: bool, partial: bool, folder: bool, expanded: bool, selected: bool,
    }

    export struct MapPickRow { name: string, kind: int, marker: color, selected: bool }
    export struct ExportFormatView { code: string, label: string }
    export struct ReviewRow {
        source-row: int, number: string, coordinates: string, datetime: string,
        metrics: string, selected: bool, suggested: bool,
    }

    // Do not grab the ListView's scroll gesture. A Flickable cancellation,
    // a release outside the row or movement beyond the slop disarms the tap.
    component RowGesture inherits TouchArea {
        callback tap(float,float);
        callback hold(float,float);
        callback begin();
        property <bool> armed;
        property <length> start-x;
        property <length> start-y;
        function moved-too-far() -> bool {
            let dx = (self.absolute-position.x + self.mouse-x - self.start-x) / 1px;
            let dy = (self.absolute-position.y + self.mouse-y - self.start-y) / 1px;
            return dx * dx + dy * dy >= 64;
        }
        Timer {
            interval: 500ms;
            running: root.armed && root.pressed && root.enabled;
            triggered => {
                if (root.armed && root.pressed && !root.moved-too-far()) {
                    root.armed = false;
                    root.hold(root.start-x / 1px, root.start-y / 1px);
                } else { root.armed = false; }
            }
        }
        pointer-event(event) => {
            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                self.start-x = self.absolute-position.x + self.mouse-x;
                self.start-y = self.absolute-position.y + self.mouse-y;
                self.armed = true;
                root.begin();
            } else if (event.kind == PointerEventKind.cancel) {
                self.armed = false;
            } else if (event.kind == PointerEventKind.up && event.button == PointerEventButton.left) {
                let click = self.armed && !self.moved-too-far() &&
                    self.mouse-x >= 0px && self.mouse-x < self.width &&
                    self.mouse-y >= 0px && self.mouse-y < self.height;
                self.armed = false;
                if (click) { root.tap(self.start-x / 1px, self.start-y / 1px); }
            }
        }
        moved => { if (self.armed && self.moved-too-far()) { self.armed = false; } }
    }

    component ExportChoiceButton inherits Rectangle {
        in property <string> label;
        in property <bool> active;
        callback clicked();
        border-radius: 4px; border-width: 1px;
        border-color: root.active ? MobileTheme.active-border : MobileTheme.border;
        background: root.active ? MobileTheme.selected : touch.pressed ? MobileTheme.pressed : MobileTheme.control;
        accessible-role: button;
        accessible-label: root.label;
        accessible-action-default => { root.clicked(); }
        Text {
            text: root.label; color: MobileTheme.ink; font-size: 13px;
            horizontal-alignment: center; vertical-alignment: center; overflow: elide;
        }
        touch := TouchArea { clicked => { root.clicked(); } }
    }

    component ListIcon inherits Rectangle {
        in property <image> glyph;
        in property <string> label;
        in property <bool> enabled: true;
        in property <bool> active;
        callback clicked();
        width: 40px; height: 40px;
        border-radius: 5px;
        border-width: 1px;
        border-color: root.active ? MobileTheme.active-border : MobileTheme.border;
        background: !root.enabled ? MobileTheme.disabled : root.active ? MobileTheme.selected : touch.pressed ? MobileTheme.pressed : MobileTheme.control;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: max(0px, min(21px, min(parent.width, parent.height) - 4px)); height: self.width; source: root.glyph;
            colorize: root.enabled ? MobileTheme.ink : MobileTheme.disabled-ink;
        }
        touch := TouchArea { enabled: root.enabled; clicked => { root.clicked(); } }
    }

    // All non-editing header targets distinguish a tap from moving the panel.
    // Use window coordinates so moving the panel does not change drag deltas.
    component HeaderGesture inherits TouchArea {
        callback activate();
        callback begin-move();
        callback move-by(length,length);
        property <bool> armed;
        property <bool> dragging;
        property <length> start-x;
        property <length> start-y;
        pointer-event(event) => {
            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                self.start-x = self.absolute-position.x + self.mouse-x;
                self.start-y = self.absolute-position.y + self.mouse-y;
                self.armed = true;
                self.dragging = false;
                root.begin-move();
            } else if (event.kind == PointerEventKind.cancel) {
                self.armed = false; self.dragging = false;
            } else if (event.kind == PointerEventKind.up && event.button == PointerEventButton.left) {
                if (self.armed) {
                    let dx = self.absolute-position.x + self.mouse-x - self.start-x;
                    let dy = self.absolute-position.y + self.mouse-y - self.start-y;
                    let moved = self.dragging || (dx / 1px) * (dx / 1px) + (dy / 1px) * (dy / 1px) >= 36;
                    let inside = self.mouse-x >= 0px && self.mouse-x < self.width &&
                                 self.mouse-y >= 0px && self.mouse-y < self.height;
                    self.armed = false; self.dragging = false;
                    if (moved) { root.move-by(dx,dy); }
                    else if (inside) { root.activate(); }
                }
            }
        }
        moved => {
            if (self.armed) {
                let dx = self.absolute-position.x + self.mouse-x - self.start-x;
                let dy = self.absolute-position.y + self.mouse-y - self.start-y;
                let px = dx / 1px;
                let py = dy / 1px;
                if (self.dragging || px * px + py * py >= 36) {
                    self.dragging = true;
                    root.move-by(dx,dy);
                }
            }
        }
    }

    component MobileListTitle inherits Rectangle {
        in property <image> glyph;
        in property <string> label;
        in property <int> count;
        in property <bool> expanded;
        callback toggle();
        callback begin-move();
        callback move-by(length,length);
        // Don't derive this width from the elided Text's own layout. A model
        // reset can otherwise leave the caption at its previous small size.
        property <length> count-width: root.count < 10 ? 24px : root.count < 100 ? 34px :
            root.count < 1000 ? 46px : root.count < 10000 ? 58px :
            root.count < 100000 ? 70px : root.count < 1000000 ? 82px : 106px;
        out property <length> caption-width: min(root.expanded ? (root.width < 300px ? 92px : 120px) :
            max(0px, root.width - 4px), max(52px, root.count-width + 34px));
        height: 42px;
        background: title-touch.pressed || root.expanded ? MobileTheme.header-active : MobileTheme.header;
        border-color: MobileTheme.border; border-width: 1px;
        accessible-role: button;
        accessible-label: root.label + " (" + root.count + ")";
        accessible-checkable: true;
        accessible-checked: root.expanded;
        accessible-action-default => { root.toggle(); }
        Image {
            x: 8px; y: (parent.height - 20px) / 2; width: 20px; height: 20px;
            source: root.glyph; colorize: root.expanded ? MobileTheme.active-ink : MobileTheme.ink;
        }
        count-text := Text {
            x: 31px; width: max(0px, root.caption-width - 31px); height: parent.height;
            text: "(" + root.count + ")";
            font-size: root.expanded && root.width < 300px && root.count > 999 ? 12px : 15px;
            color: MobileTheme.ink;
            vertical-alignment: center; overflow: elide;
        }
        title-touch := HeaderGesture {
            activate => { root.toggle(); }
            begin-move => { root.begin-move(); }
            move-by(dx,dy) => { root.move-by(dx,dy); }
        }
    }

    component HeaderIcon inherits Rectangle {
        in property <image> glyph;
        in property <string> label;
        in property <bool> enabled: true;
        in property <bool> active;
        callback clicked();
        callback begin-move();
        callback move-by(length,length);
        width: 34px; height: 34px;
        border-radius: 5px;
        border-width: 1px;
        border-color: root.active ? MobileTheme.active-border : MobileTheme.border;
        background: !root.enabled ? MobileTheme.disabled : root.active ? MobileTheme.selected : touch.pressed ? MobileTheme.pressed : MobileTheme.control;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: 20px; height: 20px; source: root.glyph;
            colorize: root.enabled ? MobileTheme.ink : MobileTheme.disabled-ink;
        }
        touch := HeaderGesture {
            activate => { if (root.enabled) { root.clicked(); } }
            begin-move => { root.begin-move(); }
            move-by(dx,dy) => { root.move-by(dx,dy); }
        }
    }

    component HeaderSearch inherits Rectangle {
        in property <bool> enabled;
        in-out property <string> text;
        callback edited(string);
        callback begin-move();
        callback move-by(length,length);
        min-width: 0px;
        horizontal-stretch: 1;
        clip: true;
        VerticalLayout {
            spacing: 0px; padding: 0px;
            editor := LineEdit {
                min-width: 0px;
                placeholder-text: "Поиск";
                font-size: 13px;
                text <=> root.text;
                enabled: root.enabled;
                edited(value) => { root.edited(value); }
            }
        }
        // Before text editing starts, the search rectangle is also draggable.
        // Once focused, retain the native editor's caret/selection gestures.
        HeaderGesture {
            enabled: !editor.has-focus || !root.enabled;
            activate => { if (root.enabled) { editor.focus(); } }
            begin-move => { root.begin-move(); }
            move-by(dx,dy) => { root.move-by(dx,dy); }
        }
    }

    component MobileObjectList inherits Rectangle {
        in property <bool> tracks;
        in property <bool> expanded;
        in property <bool> enabled;
        in property <int> count;
        in property <int> grouping;
        in property <bool> all-visible;
        in property <bool> any-visible;
        in property <[GeoListRow]> items;
        in property <length> body-height;
        in-out property <string> query;
        callback toggle-section();
        callback begin-move();
        callback move-by(length,length);
        callback search(string);
        callback group(int);
        callback row-action(string,bool);
        callback row-gesture(string,bool,float,float);
        callback dismiss-context();
        property <length> row-height: root.tracks ? 48px : 60px;
        property <length> group-side: root.width < 300px ? 28px : 34px;
        height: 42px + (root.expanded ? root.body-height : 0px);
        background: MobileTheme.surface;
        clip: true;
        changed grouping => { rows.content-y = 0px; }
        changed query => { rows.content-y = 0px; }
        title := MobileListTitle {
            x: 0px; y: 0px; width: parent.width;
            glyph: root.tracks ? @image-url("../foxy-slint/ui/icons/audio-waveform.svg") :
                @image-url("../foxy-slint/ui/icons/layout-grid-circles.svg");
            label: root.tracks ? "Треки" : "Точки";
            count: root.count;
            expanded: root.expanded;
            toggle => { root.toggle-section(); }
            begin-move => { root.begin-move(); }
            move-by(dx,dy) => { root.move-by(dx,dy); }
        }
        if root.expanded : HorizontalLayout {
            x: title.caption-width + 2px; y: 4px; width: max(0px, parent.width - self.x - 4px);
            height: 34px; spacing: 2px;
            HeaderIcon {
                width: root.group-side;
                glyph: root.any-visible ? @image-url("../foxy-slint/ui/icons/eye.svg") : @image-url("../foxy-slint/ui/icons/eye-closed.svg");
                label: (root.all-visible ? "Скрыть все " : "Показать все ") + (root.tracks ? "треки" : "точки");
                active: root.any-visible && !root.all-visible;
                enabled: root.enabled && root.count > 0;
                clicked => { root.row-action("",true); }
                begin-move => { root.begin-move(); }
                move-by(dx,dy) => { root.move-by(dx,dy); }
            }
            HeaderSearch {
                text <=> root.query;
                enabled: root.enabled;
                edited(value) => { root.search(value); }
                begin-move => { root.begin-move(); }
                move-by(dx,dy) => { root.move-by(dx,dy); }
            }
            for mode in 3 : HeaderIcon {
                width: root.group-side;
                glyph: mode == 0 ? @image-url("../foxy-slint/ui/icons/menu.svg") :
                    mode == 1 ? @image-url("../foxy-slint/ui/icons/calendar-range.svg") :
                    root.tracks ? @image-url("../foxy-slint/ui/icons/circle-gauge.svg") : @image-url("../foxy-slint/ui/icons/list-todo.svg");
                label: mode == 0 ? "Плоский список" : mode == 1 ? "По датам" : root.tracks ? "По типу транспорта" : "По категориям";
                active: root.grouping == mode;
                enabled: root.enabled;
                clicked => { root.group(mode); }
                begin-move => { root.begin-move(); }
                move-by(dx,dy) => { root.move-by(dx,dy); }
            }
        }
        rows := ListView {
            x: 0px; y: 42px; width: max(0px, root.width - scroll-lane.width);
            height: root.expanded ? root.body-height : 0px;
            vertical-scrollbar-policy: always-off;
            horizontal-scrollbar-policy: always-off;
            visible: root.expanded && root.items.length > 0;
            mouse-drag-pan-enabled: true;
            changed content-y => { root.dismiss-context(); }
            for item in root.items : Rectangle {
                height: root.row-height;
                background: item.folder ? MobileTheme.folder : item.selected ? MobileTheme.selected : MobileTheme.surface;
                accessible-role: list-item;
                ListIcon {
                    x: item.folder || root.grouping == 0 ? 4px : 17px;
                    y: (parent.height - self.height) / 2;
                    glyph: item.shown || item.partial ? @image-url("../foxy-slint/ui/icons/eye.svg") : @image-url("../foxy-slint/ui/icons/eye-closed.svg");
                    active: item.partial;
                    enabled: root.enabled;
                    label: (item.shown ? "Скрыть " : "Показать ") + item.name;
                    clicked => { root.row-action(item.key,true); }
                }
                if item.folder : Rectangle {
                    x: 50px; y: 0px; width: max(0px,parent.width - self.x - 12px); height: parent.height;
                    background: transparent;
                    Image {
                        x: 1px; y: (parent.height - 16px) / 2; width: 16px; height: 16px;
                        source: item.expanded ? @image-url("../foxy-slint/ui/icons/chevron-down.svg") : @image-url("../foxy-slint/ui/icons/chevron-right.svg");
                        colorize: MobileTheme.ink;
                    }
                    Text {
                        x: 23px; width: parent.width - 23px; height: parent.height;
                        text: item.name; font-size: 15px; font-weight: 600; color: MobileTheme.ink;
                        vertical-alignment: center; overflow: elide;
                    }
                    accessible-role: button;
                    accessible-label: item.name;
                    accessible-checkable: true;
                    accessible-checked: item.expanded;
                    accessible-action-default => { if (root.enabled) { root.row-action(item.key,false); } }
                    TouchArea { enabled: root.enabled; clicked => { root.row-action(item.key,false); } }
                }
                if !item.folder : Rectangle {
                    x: root.grouping == 0 ? 51px : 64px; y: 0px;
                    width: max(0px,parent.width - self.x - 12px); height: parent.height;
                    Rectangle {
                        x: 0px; y: 9px; width: 12px; height: 12px;
                        border-width: 1px; border-color: MobileTheme.marker-border;
                        border-radius: root.tracks ? 2px : 6px;
                        background: item.marker;
                        opacity: item.shown ? 1 : 0.45;
                    }
                    Text {
                        x: 18px; y: 3px; width: max(0px,parent.width - 18px); height: 24px;
                        text: item.name; font-size: 15px;
                        color: item.shown ? MobileTheme.ink : MobileTheme.hidden-ink;
                        vertical-alignment: center; overflow: elide;
                    }
                    Text {
                        x: 18px; y: 25px; width: max(0px,parent.width - 18px); height: 17px;
                        text: item.detail; font-size: 12px; color: MobileTheme.secondary; overflow: elide;
                    }
                    if !root.tracks : Text {
                        x: 18px; y: 41px; width: max(0px,parent.width - 18px); height: 17px;
                        text: item.metric; font-size: 12px; color: MobileTheme.secondary; overflow: elide;
                    }
                    accessible-role: button;
                    accessible-label: item.name;
                    accessible-checkable: true;
                    accessible-checked: item.selected;
                    accessible-action-default => {
                        root.row-gesture(item.key,false,(self.absolute-position.x + self.width / 2) / 1px,
                            (self.absolute-position.y + self.height / 2) / 1px);
                    }
                    RowGesture {
                        enabled: root.enabled;
                        begin => { root.dismiss-context(); }
                        tap(x,y) => { root.row-gesture(item.key,false,x,y); }
                        hold(x,y) => { root.row-gesture(item.key,true,x,y); }
                    }
                }
                Rectangle { x: 4px; y: parent.height - 1px; width: parent.width - 12px; height: 1px; background: MobileTheme.row-divider; }
            }
        }
        // Mobile scrolling is by swiping the list. Keep a separate, always
        // legible position indicator rather than obscuring the last column.
        scroll-lane := Rectangle {
            x: root.width - self.width; y: 42px;
            width: 10px; height: root.expanded ? root.body-height : 0px;
            property <length> content-size: root.items.length * root.row-height;
            property <length> limit: max(0px, self.content-size - self.height);
            property <length> thumb-size: max(min(20px,self.height / 2),
                self.height * min(1,self.height / max(1px,self.content-size)));
            visible: root.expanded && self.limit > 0px && self.height > 0px;
            Rectangle {
                x: 2px; width: 6px; height: parent.height;
                border-radius: 3px; background: MobileTheme.scroll-track;
            }
            Rectangle {
                x: 2px; width: 6px; height: parent.thumb-size;
                y: parent.limit > 0px ? (parent.height - self.height) *
                    (max(0px,min(-rows.content-y,parent.limit)) / parent.limit) : 0px;
                border-radius: 3px; background: MobileTheme.scroll-thumb;
            }
        }
        if root.expanded && root.items.length == 0 : Text {
            x: 8px; y: 42px; width: root.width - 16px; height: root.body-height;
            text: root.query != "" ? "Ничего не найдено" : root.tracks ? "Нет треков" : "Нет точек";
            font-size: 13px; color: MobileTheme.secondary; vertical-alignment: center; horizontal-alignment: center;
        }
    }

    // Same category glyphs and order as the desktop Maps list.
    export struct MapChoice {
        name: string, kind: int,
    }

    component MobileMapList inherits Rectangle {
        in property <[MapChoice]> items;
        in property <int> active-index;
        in property <bool> expanded;
        in property <bool> enabled;
        in property <length> body-height;
        callback toggle-section();
        callback begin-move();
        callback move-by(length,length);
        callback select-map(int);
        property <length> row-height: 42px;
        height: 42px + (root.expanded ? root.body-height : 0px);
        clip: true;
        MobileListTitle {
            x: 0px; y: 0px; width: root.width;
            glyph: @image-url("../foxy-slint/ui/icons/map.svg");
            label: "Карты";
            count: root.items.length;
            expanded: root.expanded;
            toggle => { root.toggle-section(); }
            begin-move => { root.begin-move(); }
            move-by(dx,dy) => { root.move-by(dx,dy); }
        }
        changed expanded => {
            if (root.expanded) {
                rows.content-y = min(0px, max(-root.active-index * root.row-height,
                    min(rows.content-y, root.body-height - (root.active-index + 1) * root.row-height)));
            }
        }
        rows := ListView {
            x: 0px; y: 42px; width: max(0px,root.width - 10px);
            height: root.expanded ? root.body-height : 0px;
            visible: root.expanded;
            vertical-scrollbar-policy: always-off;
            horizontal-scrollbar-policy: always-off;
            mouse-drag-pan-enabled: true;
            for item[index] in root.items : Rectangle {
                height: root.row-height;
                background: root.active-index == index ? MobileTheme.map-selected : row-touch.pressed ? MobileTheme.control : MobileTheme.surface;
                accessible-role: button;
                accessible-label: item.name;
                accessible-checkable: true;
                accessible-checked: root.active-index == index;
                accessible-enabled: root.enabled;
                accessible-action-default => { if (root.enabled) { root.select-map(index); } }
                Image {
                    x: 12px; y: (parent.height - 22px) / 2; width: 22px; height: 22px;
                    source: item.kind == 1 ? @image-url("../foxy-slint/ui/icons/package.svg") :
                            item.kind == 0 ? @image-url("../foxy-slint/ui/icons/folder-kanban.svg") :
                            @image-url("../foxy-slint/ui/icons/globe.svg");
                    colorize: MobileTheme.ink;
                }
                Text {
                    x: 44px; y: 0px; width: max(0px,parent.width - 50px); height: parent.height;
                    text: item.name; font-size: 15px; color: MobileTheme.ink; vertical-alignment: center; overflow: elide;
                }
                row-touch := TouchArea { enabled: root.enabled; clicked => { root.select-map(index); } }
            }
        }
        // Reserved lane (as in the object lists).
        Rectangle {
            x: root.width - 10px; y: 42px; width: 10px; height: root.expanded ? root.body-height : 0px;
            property <length> content-size: root.items.length * root.row-height;
            property <length> limit: max(0px,self.content-size - self.height);
            property <length> thumb-size: max(min(20px,self.height / 2),
                self.height * min(1,self.height / max(1px,self.content-size)));
            visible: root.expanded && self.limit > 0px && self.height > 0px;
            Rectangle {
                x: 2px; width: 6px; height: parent.height; border-radius: 3px; background: MobileTheme.scroll-track;
            }
            Rectangle {
                x: 2px; width: 6px; height: parent.thumb-size;
                y: parent.limit > 0px ? (parent.height - self.height) *
                    (max(0px,min(-rows.content-y,parent.limit)) / parent.limit) : 0px;
                border-radius: 3px; background: MobileTheme.scroll-thumb;
            }
        }
    }

    component ToolbarButton inherits Rectangle {
        in property <bool> running: false;
        in property <bool> selected: false;
        in property <bool> overlay: false;
        in property <image> glyph;
        in property <string> label;
        in property <string> mode-caption;
        in property <length> button-width: 36px;
        in property <bool> enabled: true;
        callback clicked();
        width: root.button-width; height: 36px;
        border-radius: 5px;
        border-width: 1px;
        border-color: root.selected ? MobileTheme.active-border : MobileTheme.control;
        background: !root.enabled ? MobileTheme.toolbar-disabled : touch.pressed ? MobileTheme.toolbar-pressed :
            root.running ? MobileTheme.running : root.selected ? MobileTheme.selected :
            root.overlay ? MobileTheme.notice : MobileTheme.toolbar-button;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2;
            y: (parent.height - self.height) / 2 - (root.mode-caption == "" ? 0px : 3px);
            width: min(20px, max(0px,parent.width - 6px)); height: self.width;
            source: root.glyph; colorize: root.enabled ? MobileTheme.ink : MobileTheme.toolbar-disabled-ink;
        }
        if root.mode-caption != "" : Text {
            x: 1px; y: 25px; width: parent.width - 2px; height: 10px;
            text: root.mode-caption; font-size: 8px; color: MobileTheme.ink; overflow: elide;
            horizontal-alignment: center; vertical-alignment: center;
        }
        touch := TouchArea {
            enabled: root.enabled;
            clicked => { root.clicked(); }
        }
    }

    component ServiceBadge inherits Rectangle {
        in property <image> glyph;
        in property <string> label;
        in property <bool> enabled: true;
        callback clicked();
        width: 40px; height: 40px;
        border-radius: 20px;
        border-width: 1px;
        border-color: MobileTheme.success;
        background: touch.pressed ? MobileTheme.pressed : MobileTheme.dark ? #222222b3 : #f9fafbc4;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: 22px; height: 22px;
            source: root.glyph; colorize: MobileTheme.success;
        }
        touch := TouchArea { enabled: root.enabled; clicked => { root.clicked(); } }
    }

    export component AndroidWindow inherits Window {
        title: "FoxyXplorer - Android A6.6d";
        background: MobileTheme.surface;
        in property <bool> dark-mode: true;
        in-out property <int> theme-mode;
        init => {
            MobileTheme.dark = root.dark-mode;
            Palette.color-scheme = root.dark-mode ? ColorScheme.dark : ColorScheme.light;
        }
        changed dark-mode => {
            MobileTheme.dark = root.dark-mode;
            Palette.color-scheme = root.dark-mode ? ColorScheme.dark : ColorScheme.light;
        }
        in property <bool> img-active;
        in property <bool> img-busy;
        in property <bool> download-active;
        in property <bool> img-osm;
        in property <string> img-name;
        in property <string> img-status;
        in property <string> img-problem;
        in property <bool> local-active;
        in property <TileView> img-tile;
        in property <[TileView]> tiles;
        in property <bool> kit-available;
        in property <[TileView]> geo-tiles;
        in property <[TileView]> selection-tiles;
        in property <[TileView]> geo-markers;
        in property <[GeoLabel]> geo-labels;
        in property <[DesktopAreaInfo]> area-labels;
        in property <[DrawMarker]> area-center-markers;
        in-out property <bool> show-area-labels: true;
        in property <[GeoLabel]> draft-waypoint-labels;
        in property <[GeoListRow]> track-rows;
        in property <[GeoListRow]> point-rows;
        in property <int> track-count;
        in property <int> point-count;
        in property <int> context-count;
        in property <bool> context-has-tracks;
        in property <bool> context-simplify;
        in property <bool> context-cleanup;
        in property <bool> context-tracklist;
        in property <bool> context-merge;
        in property <bool> context-split;
        in property <bool> context-convert;
        in property <bool> context-geometry;
        in property <bool> review-cleanup;
        in property <bool> review-writable;
        in property <bool> review-can-split;
        in property <bool> review-can-stitch;
        in-out property <float> simplify-tenths: 22;
        in property <[ReviewRow]> review-rows;
        in property <string> review-name;
        in property <string> review-kind;
        in property <string> review-notice;
        in property <int> review-selected;
        in property <int> review-hidden-selected;
        in property <int> review-total;
        in property <int> review-suggested;
        in property <bool> review-can-break;
        in property <bool> review-can-join;
        in property <bool> review-only-suggested;
        in property <int> review-scroll-row;
        in property <int> review-scroll-revision;
        in-out property <bool> review-map-only;
        in property <bool> review-marker-visible;
        in property <float> review-marker-x;
        in property <float> review-marker-y;
        in-out property <int> point-dialog; // 0 closed, 1 projection, 2 measurement, 3 cleanup review
        in property <string> point-dialog-name;
        in property <string> point-dialog-declination;
        in-out property <string> point-dialog-azimuth;
        in-out property <string> point-dialog-true-azimuth;
        // The Android soft keyboard does not emit LineEdit.edited, so the
        // two-way recalculation listens to property changes instead; the
        // Rust handlers skip writes that would not change the value.
        changed point-dialog-azimuth => { self.edit-projection-mag(self.point-dialog-azimuth); }
        changed point-dialog-true-azimuth => { self.edit-projection-true(self.point-dialog-true-azimuth); }
        in-out property <string> point-dialog-distance;
        in property <string> point-dialog-error;
        in property <string> point-measure-from;
        in property <string> point-measure-to;
        in property <string> point-measure-distance;
        in property <string> point-measure-bearing;
        in property <string> point-measure-true-bearing;
        changed point-dialog => { self.object-menu = 0; self.close-map-picker(); }
        in-out property <bool> prop-open;
        in property <MobilePropertyState> prop-data;
        in property <[MobileSwatch]> prop-track-colors;
        in property <[MobileSwatch]> prop-point-colors;
        in property <[MobileSwatch]> prop-more-colors;
        in property <[MobileSwatch]> prop-text-colors;
        in property <[string]> prop-categories;
        in property <string> prop-notice;
        changed prop-open => { self.object-menu = 0; self.close-map-picker(); }
        in property <float> context-x;
        in property <float> context-y;
        in property <bool> upload-open;
        // 0 draft, 1 local preparation, 2 ready to send, 3 transferring, 4 result.
        in property <int> upload-phase;
        in-out property <string> upload-folder;
        in-out property <string> upload-wpt;
        in property <bool> upload-has-points;
        in property <string> upload-summary;
        in property <string> upload-status;
        in property <string> upload-log;
        in property <string> upload-error;
        in property <float> upload-percent;
        in property <bool> upload-remaining;
        in property <bool> upload-cancelling;
        changed upload-open => { self.object-menu = 0; self.close-map-picker(); }
        in property <[ExportFormatView]> export-formats;
        in property <[MapPickRow]> map-pick-rows;
        in property <int> map-pick-token;
        in property <float> map-pick-x;
        in property <float> map-pick-y;
        in-out property <bool> map-pick-open;
        in-out property <bool> map-reference-open;
        in property <string> map-reference-text;
        function close-map-picker() {
            if (root.map-pick-open) { root.object-menu = 0; }
            root.map-pick-open = false;
            root.map-reference-open = false;
        }
        changed object-menu => { if (self.object-menu > 0) { self.map-reference-open = false; } }
        changed active-tool => { self.close-map-picker(); }
        changed show-grid => { self.close-map-picker(); }
        changed show-grid-labels => { self.close-map-picker(); }
        changed show-wiki => { self.close-map-picker(); }
        changed show-wikimapia => { self.close-map-picker(); }
        callback map-pick-row(int,int,bool,float,float);
        callback map-reference-action(int);
        callback measure-map-label(string) -> float;
        measure-map-label(name) => {
            map-label-measure.text = name;
            return map-label-measure.width / 1px;
        }
        // 0 closed, 1 icon strip, 2 export, 3 coordinate formats.
        in-out property <int> object-menu;
        property <bool> export-to-file;
        changed open-list => { self.object-menu = 0; self.close-map-picker(); }
        changed settings-open => { self.object-menu = 0; self.close-map-picker(); }
        changed sync-open => { self.object-menu = 0; self.close-map-picker(); }
        changed drop-open => { self.object-menu = 0; self.close-map-picker(); }
        changed img-busy => { if (self.img-busy) { self.object-menu = 0; self.close-map-picker(); } }
        // 0 closed, 1 files/services, 2 visibility, 3 edit/history.
        property <int> command-menu: 0;
        in property <int> selected-count: 0;
        in property <bool> can-undo;
        in property <bool> can-redo;
        property <bool> edit-commands-available: root.kit-available && !root.img-busy &&
            !root.edit-active && root.draw-count == 0;
        in property <int> track-display-mode: 0;
        in-out property <bool> tools-open;
        // Keep the tool selection independent of the expanded/collapsed
        // tool palette. 0 pan, 1 track, 2 polygon, 3 circle, 4 geometry edit, 5 waypoint.
        in property <int> active-tool: 0;
        in property <int> draw-count;
        in property <bool> draw-can-finish;
        in property <string> draw-line;
        in property <string> draw-fill;
        in property <color> draw-color;
        in property <color> draw-fill-color;
        in property <[DrawMarker]> draw-markers;
        in property <[DrawLabel]> draw-labels;
        in property <bool> edit-active;
        in property <bool> edit-can-undo;
        in property <bool> edit-can-delete;
        in property <bool> edit-dragging;
        in property <string> edit-line;
        in property <string> edit-fill;
        in property <color> edit-color;
        in property <color> edit-fill-color;
        in property <[EditMarker]> edit-markers;
        in property <[DrawLabel]> edit-labels;
        property <bool> map-chrome-visible: !root.settings-open && !root.drop-open &&
            !root.sync-open && !root.prop-open && !root.upload-open && root.point-dialog == 0;
        in property <bool> grid-available;
        in property <bool> wiki-available;
        in-out property <bool> show-dem: false;
        in property <bool> dem-ready;
        in property <image> dem-image;
        in property <image> dem-palette;
        in property <[DesktopDemTick]> dem-ticks;
        in property <string> dem-status;
        in-out property <bool> show-grid: true;
        in-out property <bool> show-grid-labels: true;
        in-out property <bool> show-utm-grid: false;
        in-out property <bool> show-wiki: true;
        in property <bool> tracks-all-visible;
        in property <bool> tracks-any-visible;
        in property <bool> points-all-visible;
        in property <bool> points-any-visible;
        in property <int> track-grouping;
        in property <int> point-grouping;
        in-out property <string> track-query;
        in-out property <string> point-query;
        // 0 is collapsed/docked at the right edge, 1 tracks, 2 waypoints, 3 maps.
        in-out property <int> open-list: 0;
        in-out property <int> previous-object-list: 0;
        in-out property <float> floating-x: -1;
        in-out property <float> floating-y: -1;
        in property <bool> geo-raster-active;
        in property <image> geo-raster;
        in property <[GridLabel]> grid-labels;
        in property <[WikiLabel]> wiki-labels;
        in property <string> grid-lines;
        in property <string> grid-nodes;
        in property <color> grid-color: #ff0000;
        in property <color> utm-color: #ff0000d9;
        in property <string> utm-lines;
        in property <string> utm-boundaries;
        in property <[GridLabel]> utm-labels;
        in-out property <bool> show-wikimapia: false;
        in property <[string]> wm-polygons;
        in property <color> wm-stroke: #ff0000f2;
        in property <color> wm-fill: #ff000012;
        in property <string> wm-hover-text;
        in property <string> wm-status;
        in-out property <bool> search-open: false;
        in-out property <string> search-query;
        in property <[DesktopSearchRow]> search-rows;
        in property <int> search-status;
        in property <int> search-total;
        in property <string> search-img-status;
        in-out property <int> search-active-row: -1;
        in property <bool> search-marker-visible;
        in property <float> search-marker-x;
        in property <float> search-marker-y;
        changed command-menu => { if (self.command-menu != 0) { self.search-open = false; } }
        in property <bool> wm-selected;
        in property <bool> wm-detail-active;
        in property <string> wm-title;
        in property <string> wm-detail-text;
        out property <bool> wm-map-moving: gesture.active || drag.pressed;
        in property <[MapChoice]> map-rows;
        in-out property <int> map-index;
        in property <string> operation-status;
        // A message shares the menu row. Collapse the strip only when a
        // new message arrives (not when another panel opens or a job begins).
        changed operation-status => { if (self.operation-status != "") { self.command-menu = 0; } }
        in property <string> operation-line;
        in-out property <string> error-notice;
        changed error-notice => { if (self.error-notice != "") { self.command-menu = 0; } }
        // Keep cancellation accessible from the first moment of a transfer.
        changed download-active => { if (self.download-active) { self.command-menu = 0; } }
        in property <bool> xyz-active: true;
        in property <string> online-credit;
        in property <float> scale-bar-width;
        in property <string> scale-bar-label;
        in property <bool> online-paused;
        in-out property <bool> settings-open;
        // About section: version, licenses reader and update check.
        in property <string> about-version;
        in property <string> licenses-contents;
        in-out property <bool> licenses-open;
        in property <string> update-status;
        in property <bool> update-busy;
        in property <bool> update-available;
        callback open-licenses();
        callback licenses-back();
        callback open-link(string);
        callback check-update();
        in-out property <bool> sync-open;
        in-out property <int> sync-role;
        in-out property <int> sync-ip-index: -1;
        in-out property <string> sync-peer-ip;
        in property <[string]> sync-ips;
        in property <bool> sync-active;
        in property <bool> sync-stopping;
        in property <bool> sync-blocked;
        in property <bool> sync-pinned;
        in-out property <bool> sync-forget-armed;
        in-out property <bool> sync-confirmed;
        in property <int> sync-phase;
        in property <string> sync-folder;
        in property <string> sync-code;
        in property <string> sync-status: "Выключен";
        in property <string> sync-details;
        in property <string> sync-events;
        in-out property <bool> drop-open;
        in property <int> drop-phase;
        in property <[string]> drop-ips;
        in-out property <int> drop-ip-index: -1;
        in property <string> drop-url;
        in property <image> drop-qr;
        in property <string> drop-folder;
        in property <string> drop-error;
        in property <int> drop-saved;

        in property <bool> workspace-configured;
        in property <string> workspace-name;
        in property <bool> img-configured;
        in property <string> configured-img-name;
        // The reused local/IMG adapters also publish these diagnostics.
        in property <int> tile-ready;
        in property <int> tile-total;
        in property <int> tile-pending;
        in property <int> tile-failed;
        in property <bool> local-limited;
        in property <string> camera-info;
        in property <bool> can-zoom-in;
        in property <bool> can-zoom-out;
        out property <float> viewport-width: viewport.width / 1px;
        out property <float> viewport-height: viewport.height / 1px;
        callback pan-by(float,float);
        callback choose-draw-tool(int);
        callback draw-tap(float,float,int);
        callback undo-draw();
        callback finish-draw();
        callback cancel-draw();
        callback edit-geometry();
        callback undo-geometry();
        callback delete-geometry-vertex();
        callback finish-geometry();
        callback cancel-geometry();
        callback geometry-press(float,float) -> bool;
        callback geometry-move(float,float);
        callback geometry-release(float,float,bool);
        callback geometry-abort();
        // Shared guard for potentially synthetic pointer events around a pinch.
        callback map-contact() -> bool;
        callback pinch-start(float,float,float);
        callback pinch-move(float,float,float);
        callback pinch-end(bool);
        callback sync-show();
        callback sync-start();
        callback sync-stop();
        callback sync-refresh();
        callback sync-confirm(string);
        callback sync-forget();
        callback drop-show();
        callback drop-start();
        callback drop-stop();
        callback drop-refresh();
        callback drop-select(int);
        callback choose-root();
        callback choose-img();
        callback clear-img();
        callback choose-kit();
        callback choose-remote();
        callback edit-ftp();
        callback edit-wikimapia();
        callback map-pick-tap(float,float);
        callback cancel-map-pick();
        callback search-map-dismiss();
        callback search-navigate(string,int,string,bool);
        callback wm-close();
        callback wm-open();
        callback cancel-download();
        callback choose-geodata();
        callback open-session();
        callback save-session();
        callback clear-session();
        callback list-query(bool,string);
        callback list-group(bool,int);
        callback list-row(bool,string,bool);
        callback list-gesture(bool,string,bool,float,float);
        callback open-upload();
        callback prepare-upload(string, bool);
        callback send-upload();
        callback cancel-upload();
        callback close-upload();
        callback export-objects(string,bool);
        callback open-properties();
        callback center-context();
        callback delete-context();
        callback copy-track();
        callback set-simplify-tolerance(float);
        callback set-theme(int);
        callback simplify-tracks();
        callback cleanup-track();
        callback open-track-list();
        callback merge-tracks();
        callback split-segments();
        callback convert-area();
        callback review-outside-grid();
        callback review-center();
        callback review-toggle(int);
        callback review-filter(bool);
        callback review-clear();
        callback review-locate(int);
        callback review-edit(int);
        callback review-repeat();
        callback review-close();
        callback copy-coordinates(int);
        callback open-projection();
        callback measure-points();
        callback finish-point-dialog(bool,string,string);
        callback edit-projection-mag(string);
        callback edit-projection-true(string);
        callback edit-property(int,string);
        callback finish-properties(bool);
        callback save-properties(string);
        callback select-property-source;
        callback select-map(int);
        callback dismiss-message();
        callback fit-map();
        callback cycle-track-display();
        callback select-all-or-clear(bool);
        callback delete-selected();
        callback history-action(bool);

        Rectangle {
            x: -10000px; y: -10000px; width: 0px; height: 0px; clip: true;
            map-label-measure := Text { x: 0px; y: 0px; height: 24px; font-size: 13px; }
        }
        VerticalLayout {
            padding-top: root.safe-area-insets.top;
            padding-bottom: root.safe-area-insets.bottom;
            padding-left: root.safe-area-insets.left;
            padding-right: root.safe-area-insets.right;
            spacing: 0px;


            viewport := Rectangle {
                background: #d7d9d7;
                min-height: 48px; min-width: 48px;
                horizontal-stretch: 1; vertical-stretch: 1;
                clip: true;
                // The floating lists need to yield only when an open
                // horizontal toolbar actually reaches them.
                property <length> command-strip-width: max(0px, min(self.width - 48px,
                    root.command-menu == 1 ? 370px : root.command-menu == 2 ? 360px :
                    root.command-menu == 3 ? 200px : 0px));
                property <length> command-strip-right: 44px + self.command-strip-width;
                property <length> picker-width: max(0px, min(320px, self.width - 12px));
                property <length> picker-reserve: root.map-reference-open ? 84px :
                    root.object-menu == 3 ? 180px : root.object-menu == 2 ? 100px : 56px;
                property <length> picker-row-height: 38px;
                property <length> picker-height: max(0px, min(8px + root.map-pick-rows.length * self.picker-row-height,
                    min(self.height * 0.70, max(46px, self.height - self.picker-reserve - 12px))));
                property <length> picker-left: max(6px, min(root.map-pick-x * 1px - self.picker-width / 2,
                    self.width - self.picker-width - 6px));
                property <length> picker-preferred-top: max(6px, min(
                    root.map-pick-y * 1px + 14px + self.picker-height <= self.height - 6px ?
                        root.map-pick-y * 1px + 14px : root.map-pick-y * 1px - self.picker-height - 14px,
                    self.height - self.picker-height - 6px));
                property <length> picker-top: self.picker-preferred-top >= self.picker-reserve + 6px ?
                    self.picker-preferred-top : max(6px, min(self.picker-preferred-top,
                        self.height - self.picker-height - self.picker-reserve - 6px));
                // Both strips follow the touch point, exactly as they do for
                // the floating lists. Placing the action strip beside the
                // candidate list kept that list visible, but moved the actions
                // away from the finger; consistency with the lists matters more.
                pure function adjacent-x(w: length, finger-x: length) -> length {
                    return max(6px, min(finger-x - w / 2, self.width - w - 6px));
                }
                pure function adjacent-y(w: length, h: length, finger-y: length) -> length {
                    return max(6px, min(finger-y + 14px + h <= self.height - 6px ?
                        finger-y + 14px : finger-y - h - 14px, self.height - h - 6px));
                }
                property <length> footer-overlays: attribution.height
                    + dem-footer.height + (dem-footer.visible ? 4px : 0px)
                    + wm-footer.height + (wm-footer.visible ? 4px : 0px);
                // Lists stay above the scale, without changing the map's
                // dimensions. The service badges share the lower overlay row.
                property <length> bottom-overlays: self.footer-overlays
                    + (map-scale.visible ? map-scale.height + 4px : 0px);
                if root.img-active : Image {
                    x: root.img-tile.left * 1px; y: root.img-tile.top * 1px;
                    width: root.img-tile.tile-width * 1px; height: root.img-tile.tile-height * 1px;
                    image-fit: fill; source: root.img-tile.picture;
                }
                for tile in root.tiles : Image {
                    x: tile.left * 1px; y: tile.top * 1px;
                    width: tile.tile-width * 1px; height: tile.tile-height * 1px;
                    image-fit: fill; source: tile.picture;
                }
                if root.show-dem && root.dem-ready : Image {
                    x: 0px; y: 0px; width: parent.width; height: parent.height;
                    image-fit: fill; source: root.dem-image;
                }
                for polygon in root.wm-polygons : Path {
                    visible: root.show-wikimapia;
                    x: 0px; y: 0px; width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px;
                    fit: fill;
                    commands: polygon;
                    fill: root.wm-fill; stroke: root.wm-stroke; stroke-width: 1.2px;
                }
                for tile in root.geo-tiles : Image {
                    x: tile.left * 1px; y: tile.top * 1px;
                    width: tile.tile-width * 1px; height: tile.tile-height * 1px;
                    image-fit: fill; source: tile.picture;
                }
                if root.geo-raster-active : Image {
                    width: parent.width; height: parent.height;
                    image-fit: fill; source: root.geo-raster;
                }
                // Independent desktop selection pass above the base geometry,
                // also when the base geometry uses the full-raster fallback.
                for tile in root.selection-tiles : Image {
                    x: tile.left * 1px; y: tile.top * 1px;
                    width: tile.tile-width * 1px; height: tile.tile-height * 1px;
                    image-fit: fill; source: tile.picture;
                }
                for marker in root.geo-markers : Image {
                    x: marker.left * 1px; y: marker.top * 1px;
                    width: marker.tile-width * 1px; height: marker.tile-height * 1px;
                    image-fit: fill; source: marker.picture;
                }
                for label in root.wiki-labels : Rectangle {
                    visible: root.show-wiki;
                    x: label.anchor-x * 1px; y: label.anchor-y * 1px;
                    width: 0px; height: 0px;
                    Rectangle {
                        x: -5px; y: -5px; width: 10px; height: 10px;
                        border-radius: 5px; border-width: 1px; border-color: #333;
                        background: #ccc;
                    }
                    Rectangle { x: -0.5px; y: -16px; height: 11px; width: 1px; background: #555; }
                    Rectangle {
                        y: -40px; x: -self.width / 2;
                        width: max(40px, wiki-text.preferred-width + 16px);
                        height: 24px;
                        border-radius: 3px; border-color: #555; border-width: 1px; background: #ddd;
                        wiki-text := Text { x: 8px; width: parent.width - 16px; height: parent.height;
                            text: label.name; font-size: 13px; color: black; horizontal-alignment: center; vertical-alignment: center; }
                    }
                }
                if root.show-grid && root.grid-lines != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.grid-lines; stroke: root.grid-color; stroke-width: 1.5px;
                }
                if root.show-grid && root.grid-nodes != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.grid-nodes; fill: root.grid-color;
                }
                for label in root.grid-labels : Rectangle {
                    visible: root.show-grid && root.show-grid-labels;
                    x: label.left * 1px; y: label.top * 1px;
                    width: label.label-width * 1px; height: label.label-height * 1px;
                    background: #000000b3;
                    Text { x: 3px; width: parent.width - 6px; height: parent.height;
                        text: label.text; color: white; font-size: 13px; vertical-alignment: center; }
                }
                if root.show-utm-grid && root.utm-lines != "" : Path {
                    x: 0px; y: 0px; width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px;
                    fit: fill;
                    commands: root.utm-lines; stroke: root.utm-color; stroke-width: 1px;
                }
                if root.show-utm-grid && root.utm-boundaries != "" : Path {
                    x: 0px; y: 0px; width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px;
                    fit: fill;
                    commands: root.utm-boundaries; stroke: root.utm-color; stroke-width: 2px;
                }
                for label in root.utm-labels : Rectangle {
                    visible: root.show-utm-grid;
                    x: label.left * 1px; y: label.top * 1px;
                    width: label.label-width * 1px; height: label.label-height * 1px;
                    background: #000000c7;
                    Text {
                        width: parent.width; height: parent.height;
                        text: label.text; color: white; font-size: 12px; font-family: "monospace";
                        horizontal-alignment: center; vertical-alignment: center;
                    }
                }
                for label in root.geo-labels : MapWaypointLabel { waypoint: label; }
                for label in root.area-labels : AreaInfo {
                    info: label; visible: root.show-area-labels;
                }
                for marker in root.area-center-markers : Rectangle {
                    visible: root.show-area-labels;
                    x: marker.x * 1px - 4px; y: marker.y * 1px - 4px;
                    width: 8px; height: 8px; border-radius: 4px;
                    background: white; border-color: #333333; border-width: 1.5px;
                }
                for label in root.draft-waypoint-labels : MapWaypointLabel { waypoint: label; }
                // Geographic drafts are rendered above the committed
                // geometry without touching the map tile or object caches.
                if root.draw-count > 0 && root.draw-fill != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.draw-fill; fill: root.draw-fill-color;
                }
                if root.draw-count > 0 && root.draw-line != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.draw-line; stroke: root.draw-color; stroke-width: 2.2px;
                }
                for marker in root.draw-markers : Rectangle {
                    x: marker.x * 1px - 4.5px; y: marker.y * 1px - 4.5px;
                    width: 9px; height: 9px; border-radius: 4.5px;
                    background: root.draw-color; border-color: #ffffff; border-width: 1.5px;
                }
                for label in root.draw-labels : Rectangle {
                    x: label.left * 1px; y: label.top * 1px;
                    width: label.label-width * 1px; height: label.label-height * 1px;
                    background: #222222e6; border-radius: 4px; clip: true;
                    Text {
                        x: 3px; width: max(0px, parent.width - 6px); height: parent.height;
                        text: label.text; font-size: label.total ? 13px : 12px;
                        color: white; wrap: no-wrap; overflow: elide;
                        horizontal-alignment: center; vertical-alignment: center;
                    }
                }
                // Geometry-edit draft replaces only the selected object in
                // the visual overlay. Source data and visibility are untouched.
                if root.edit-active && root.edit-fill != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.edit-fill; fill: root.edit-fill-color;
                }
                if root.edit-active && root.edit-line != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.edit-line; stroke: root.edit-color; stroke-width: 2.5px;
                }
                for marker in root.edit-markers : Rectangle {
                    width: marker.kind == 0 ? 9px : 15px; height: self.width;
                    x: marker.x * 1px - self.width / 2; y: marker.y * 1px - self.height / 2;
                    border-radius: marker.kind == 2 ? 3px : self.width / 2;
                    background: marker.kind == 1 ? #327dff : marker.kind == 2 ? #ffa64d : #ffffff;
                    border-width: 1.5px; border-color: #222222;
                }
                for label in root.edit-labels : Rectangle {
                    x: label.left * 1px; y: label.top * 1px;
                    width: label.label-width * 1px; height: label.label-height * 1px;
                    background: #222222e6; border-radius: 4px; clip: true;
                    Text {
                        x: 3px; width: max(0px, parent.width - 6px); height: parent.height;
                        text: label.text; font-size: label.total ? 13px : 12px;
                        color: white; wrap: no-wrap; overflow: elide;
                        horizontal-alignment: center; vertical-alignment: center;
                    }
                }
                if root.search-marker-visible : Rectangle {
                    x: root.search-marker-x * 1px - 24px; y: root.search-marker-y * 1px - 24px;
                    width: 48px; height: 48px; background: transparent;
                    Rectangle { x: 7px; y: 7px; width: 34px; height: 34px; border-radius: 17px; border-width: 3px; border-color: white; background: transparent; }
                    Rectangle { x: 8px; y: 8px; width: 32px; height: 32px; border-radius: 16px; border-width: 2px; border-color: #ff3333; background: transparent; }
                    Rectangle { x: 22.5px; y: 0px; width: 3px; height: 48px; background: white; }
                    Rectangle { x: 0px; y: 22.5px; width: 48px; height: 3px; background: white; }
                    Rectangle { x: 23.25px; y: 0px; width: 1.5px; height: 48px; background: #ff3333; }
                    Rectangle { x: 0px; y: 23.25px; width: 48px; height: 1.5px; background: #ff3333; }
                }
                gesture := ScaleRotateGestureHandler {
                    x: 0px;
                    y: 0px;
                    width: parent.width;
                    height: parent.height;
                    started => {
                        root.close-map-picker();
                        root.object-menu = 0;
                        if (drag.edit-grabbed) { root.geometry-abort(); drag.edit-grabbed = false; }
                        drag.ready = false;
                        if (!root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only))) { root.pinch-start(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    updated => {
                        if (!root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only))) { root.pinch-move(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    ended => {
                        drag.ready = false;
                        root.pinch-end(false);
                    }
                    cancelled => {
                        if (drag.edit-grabbed) { root.geometry-abort(); drag.edit-grabbed = false; }
                        drag.ready = false;
                        root.pinch-end(true);
                    }
                    // The recognizer is the parent of the one-finger area so
                    // it can intercept a gesture that starts as an ordinary drag.
                    drag := TouchArea {
                        x: 0px;
                        y: 0px;
                        width: parent.width;
                        height: parent.height;
                        property <bool> ready: false;
                        property <float> last-x;
                        property <float> last-y;
                        property <float> start-x;
                        property <float> start-y;
                        property <bool> panned;
                        property <bool> long-contact;
                        property <bool> hold-armed;
                        property <bool> edit-grabbed;
                        property <int> press-tool;
                        function moved-too-far() -> bool {
                            let dx = self.mouse-x / 1px - self.start-x;
                            let dy = self.mouse-y / 1px - self.start-y;
                            // A slightly wider dead zone for finger jitter
                            // while holding the map, unchanged for drawing.
                            return dx * dx + dy * dy >= (self.press-tool == 0 && root.active-tool == 0 && root.map-chrome-visible ? 144 : 36);
                        }
                        Timer {
                            interval: 500ms;
                            running: drag.hold-armed && drag.pressed && drag.ready &&
                                !drag.panned && !gesture.active;
                            triggered => {
                                // Commit only on a clean release; a following
                                // pan or pinch must never open the picker.
                                drag.long-contact = !drag.moved-too-far();
                                drag.hold-armed = false;
                            }
                        }
                        pointer-event(event) => {
                            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                                root.cancel-map-pick();
                                root.close-map-picker();
                                root.object-menu = 0;
                                let clean-contact = root.map-contact();
                                self.ready = (clean-contact || root.active-tool == 0) && !gesture.active && !root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only));
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                                self.start-x = self.last-x;
                                self.start-y = self.last-y;
                                self.press-tool = root.point-dialog == 0 ? root.active-tool : 0;
                                self.panned = false;
                                self.long-contact = false;
                                self.hold-armed = clean-contact && self.ready && self.press-tool == 0 &&
                                    root.active-tool == 0 && root.map-chrome-visible && !root.search-open;
                                self.edit-grabbed = false;
                                if (self.ready && root.map-chrome-visible && self.press-tool == 4 && root.edit-active) {
                                    self.edit-grabbed = root.geometry-press(self.start-x,self.start-y);
                                    // Blank map pans just as in the hand tool.
                                    if (!self.edit-grabbed) { self.press-tool = 0; }
                                }
                            } else if (event.kind == PointerEventKind.up || event.kind == PointerEventKind.cancel) {
                                let clean-contact = root.map-contact();
                                if (self.edit-grabbed) {
                                    root.geometry-release(
                                        self.panned || self.moved-too-far() ? self.mouse-x / 1px : self.start-x,
                                        self.panned || self.moved-too-far() ? self.mouse-y / 1px : self.start-y,
                                        event.kind == PointerEventKind.cancel || !clean-contact || !self.ready || gesture.active ||
                                        root.img-busy || !root.map-chrome-visible);
                                    self.edit-grabbed = false;
                                } else if (event.kind == PointerEventKind.up && event.button == PointerEventButton.left &&
                                    clean-contact && self.ready && !self.panned && !gesture.active &&
                                    !root.img-busy && root.map-chrome-visible &&
                                    ((self.press-tool > 0 && self.press-tool < 4) || self.press-tool == 5) &&
                                    self.press-tool == root.active-tool &&
                                    !self.moved-too-far() &&
                                    self.mouse-x >= 0px && self.mouse-x < self.width &&
                                    self.mouse-y >= 0px && self.mouse-y < self.height) {
                                    root.draw-tap(self.mouse-x / 1px, self.mouse-y / 1px, self.press-tool);
                                } else if (event.kind == PointerEventKind.up && event.button == PointerEventButton.left &&
                                    clean-contact && self.ready && !self.panned && !gesture.active &&
                                    !root.img-busy && root.map-chrome-visible &&
                                    self.press-tool == 0 && root.active-tool == 0 && !self.moved-too-far() &&
                                    self.mouse-x >= 0px && self.mouse-x < self.width &&
                                    self.mouse-y >= 0px && self.mouse-y < self.height) {
                                    if (root.search-open) { root.search-map-dismiss(); }
                                    else if (self.long-contact) { root.map-pick-tap(self.start-x, self.start-y); }
                                }
                                self.hold-armed = false;
                                self.long-contact = false;
                                self.ready = false;
                            }
                        }
                        moved => {
                            if (self.pressed) {
                                let clean-contact = root.map-contact();
                                if (!clean-contact) { self.hold-armed = false; self.long-contact = false; }
                                if (!clean-contact && self.press-tool > 0) {
                                    if (self.edit-grabbed) { root.geometry-abort(); self.edit-grabbed = false; }
                                    self.ready = false;
                                }
                            }
                            if (self.pressed && self.ready && !gesture.active && !root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only))) {
                                // Small finger jitter must not count as a pan or
                                // generate a menu / vertex after a real drag.
                                if (self.edit-grabbed) {
                                    if (self.moved-too-far() || self.panned) {
                                        self.panned = true;
                                        root.geometry-move(self.mouse-x / 1px,self.mouse-y / 1px);
                                    }
                                } else if ((self.press-tool == 0 && !root.map-chrome-visible) ||
                                    self.panned || self.moved-too-far()) {
                                    self.panned = true;
                                    root.pan-by(self.mouse-x / 1px - self.last-x, self.mouse-y / 1px - self.last-y);
                                    self.last-x = self.mouse-x / 1px;
                                    self.last-y = self.mouse-y / 1px;
                                }
                            }
                        }
                    }
                }
                // Overlay: the panel occupies only its own bounds and does
                // not resize the viewport. Maps stay accessible without a kit.
                if root.map-rows.length > 0 && root.point-dialog != 3 : Rectangle {
                    width: min(min(316px, max(0px, viewport.width - 16px)), max(240px, viewport.width * 0.86));
                    // x is the current interpolated left edge (including
                    // the docked/peek state), not the assumed panel width.
                    property <bool> overlaps-command: root.map-chrome-visible && root.command-menu != 0 &&
                        viewport.command-strip-width > 0px &&
                        self.x < viewport.command-strip-right + 4px && self.x + self.width > 40px;
                    property <length> top-limit: max(4px, min(self.overlaps-command ?
                        (root.command-menu * 44px + 4px) : 48px,
                        viewport.height - self.headers - 44px - viewport.bottom-overlays - 8px));
                    property <length> headers: root.kit-available ? 126px : 42px;
                    property <length> bottom-reserve: min(max(8px, viewport.height - self.top-limit - self.headers - (root.open-list == 0 ? 0px : self.row-height)),
                        viewport.bottom-overlays + 8px);
                    property <length> limit-height: max(self.headers, viewport.height - self.top-limit - self.bottom-reserve);
                    property <length> row-height: root.open-list == 3 ? 42px : root.open-list == 1 ? 48px : 60px;
                    property <int> row-count: root.open-list == 3 ? root.map-rows.length :
                        root.open-list == 1 ? root.track-rows.length : root.point-rows.length;
                    property <length> body-height: root.open-list == 0 ? 0px :
                        max(0px, min(max(44px, self.row-count * self.row-height), self.limit-height - self.headers));
                    height: self.headers + self.body-height;
                    property <length> right-limit: max(8px, viewport.width - self.width - 8px);
                    property <length> bottom-limit: max(self.top-limit, viewport.height - self.height - self.bottom-reserve);
                    // Reserve a stable three-digit gutter and grow it for
                    // larger sessions without querying an invisible Text.
                    property <int> max-count: max(root.map-rows.length, max(root.track-count, root.point-count));
                    property <length> peek-width: min(self.width, self.max-count < 1000 ? 88px :
                        self.max-count < 10000 ? 100px : self.max-count < 100000 ? 112px :
                        self.max-count < 1000000 ? 124px : 148px);
                    property <length> dock-x: max(0px, viewport.width - self.peek-width);
                    property <length> expanded-x: root.floating-x < 0 ? self.right-limit :
                        max(8px, min(root.floating-x * 1px, self.right-limit));
                    property <float> reveal: root.open-list == 0 ? 0 : 1;
                    // Animate only the reveal factor, not x itself. Dragging
                    // an open panel remains synchronous with the pointer.
                    animate reveal { duration: 180ms; easing: ease-in-out; }
                    x: self.dock-x + (self.expanded-x - self.dock-x) * self.reveal;
                    y: root.floating-y < 0 ? self.top-limit : max(self.top-limit, min(root.floating-y * 1px, self.bottom-limit));
                    property <length> drag-x;
                    property <length> drag-y;
                    callback begin-move();
                    callback move-by(length,length);
                    begin-move => {
                        root.object-menu = 0;
                        self.drag-x = self.expanded-x; self.drag-y = self.y;
                    }
                    move-by(dx,dy) => {
                        // Docked headers move vertically along the edge,
                        // without overwriting the last expanded x position.
                        if (root.open-list != 0) {
                            root.floating-x = max(8px, min(self.drag-x + dx, self.right-limit)) / 1px;
                        }
                        root.floating-y = max(self.top-limit, min(self.drag-y + dy, self.bottom-limit)) / 1px;
                    }
                    function toggle(kind: int) {
                        if (kind == 3 && root.open-list != 3) {
                            root.previous-object-list = root.open-list == 1 || root.open-list == 2 ? root.open-list : 0;
                        } else {
                            root.previous-object-list = 0;
                        }
                        root.open-list = root.open-list == kind ? 0 : kind;
                    }
                    background: MobileTheme.surface;
                    border-radius: 6px; clip: true;
                    drop-shadow-blur: 7px; drop-shadow-offset-y: 2px; drop-shadow-color: #00000066;
                    TouchArea { }
                    MobileMapList {
                        x: 0px; y: 0px; width: parent.width;
                        expanded: root.open-list == 3; enabled: !root.img-busy;
                        items: root.map-rows; active-index: root.map-index; body-height: parent.body-height;
                        toggle-section => { parent.toggle(3); }
                        begin-move => { parent.begin-move(); }
                        move-by(dx,dy) => { parent.move-by(dx,dy); }
                        select-map(index) => { root.select-map(index); }
                    }
                    if root.kit-available : MobileObjectList {
                        x: 0px; y: 42px + (root.open-list == 3 ? parent.body-height : 0px); width: parent.width;
                        tracks: true; expanded: root.open-list == 1; enabled: !root.img-busy && !root.edit-active;
                        count: root.track-count; grouping: root.track-grouping;
                        all-visible: root.tracks-all-visible; any-visible: root.tracks-any-visible;
                        items: root.track-rows; body-height: parent.body-height;
                        query <=> root.track-query;
                        toggle-section => { parent.toggle(1); }
                        begin-move => { parent.begin-move(); }
                        move-by(dx,dy) => { parent.move-by(dx,dy); }
                        search(value) => { root.list-query(true,value); }
                        group(mode) => { root.list-group(true,mode); }
                        row-action(key,eye) => { root.list-row(true,key,eye); }
                        row-gesture(key,long,x,y) => { root.list-gesture(true,key,long,x,y); }
                        dismiss-context => { root.object-menu = 0; root.close-map-picker(); }
                    }
                    if root.kit-available : MobileObjectList {
                        x: 0px; y: 84px + (root.open-list == 3 ? parent.body-height : 0px) +
                            (root.open-list == 1 ? parent.body-height : 0px); width: parent.width;
                        expanded: root.open-list == 2; enabled: !root.img-busy && !root.edit-active;
                        count: root.point-count; grouping: root.point-grouping;
                        all-visible: root.points-all-visible; any-visible: root.points-any-visible;
                        items: root.point-rows; body-height: parent.body-height;
                        query <=> root.point-query;
                        toggle-section => { parent.toggle(2); }
                        begin-move => { parent.begin-move(); }
                        move-by(dx,dy) => { parent.move-by(dx,dy); }
                        search(value) => { root.list-query(false,value); }
                        group(mode) => { root.list-group(false,mode); }
                        row-action(key,eye) => { root.list-row(false,key,eye); }
                        row-gesture(key,long,x,y) => { root.list-gesture(false,key,long,x,y); }
                        dismiss-context => { root.object-menu = 0; root.close-map-picker(); }
                    }
                }
                attribution := Rectangle {
                    property <string> base-credit: root.xyz-active ? root.online-credit :
                        root.img-active && root.img-osm ? "© OpenStreetMap contributors · openstreetmap.org/copyright" : "";
                    property <string> full-credit: self.base-credit + (root.show-dem && root.dem-ready ?
                        (self.base-credit == "" ? "" : " · ") + "Copernicus DEM GLO-30 © DLR / Airbus — EU / ESA" : "")
                        + (root.show-wikimapia ?
                            (self.base-credit != "" || (root.show-dem && root.dem-ready) ? " · " : "")
                            + "© Wikimapia.org · CC BY-SA 3.0" : "");
                    visible: self.full-credit != "";
                    x: 6px; y: parent.height - self.height - 4px;
                    width: parent.width - 12px;
                    height: self.visible ? credit.preferred-height + 6px : 0px;
                    background: #ffffffcc;
                    credit := Text {
                        x: 3px; y: 3px; width: parent.width - 6px;
                        text: attribution.full-credit;
                        color: #333; font-size: 10px; wrap: word-wrap;
                    }
                }
                wm-footer := Rectangle {
                    visible: root.show-wikimapia;
                    x: 6px; width: max(0px, parent.width - 12px);
                    height: self.visible ? 24px : 0px;
                    y: dem-footer.y - self.height - (dem-footer.visible ? 4px : 0px);
                    background: #0d0f14c7; border-radius: 4px;
                    Text {
                        x: 5px; width: max(0px, parent.width - 10px); height: parent.height;
                        text: root.wm-status; color: white; font-size: 12px;
                        vertical-alignment: center; overflow: elide;
                    }
                }
                // Horizontal DEM legend: the same sampled palette and percentile
                // labels as the desktop, with wider spacing for horizontal text.
                dem-footer := Rectangle {
                    property <bool> scale-visible: root.show-dem && root.dem-ready && self.width >= 150px;
                    visible: self.scale-visible || (root.show-dem && root.dem-status != "");
                    x: 6px; width: max(0px, parent.width - 12px);
                    height: self.scale-visible ? 36px : self.visible ? 24px : 0px;
                    y: parent.height - self.height - attribution.height - (attribution.visible ? 8px : 4px);
                    background: #0d0f14c7; border-radius: 4px;
                    if dem-footer.scale-visible : Image {
                        x: 34px; y: 4px; width: parent.width - 68px; height: 10px;
                        image-fit: fill; source: root.dem-palette;
                    }
                    if dem-footer.scale-visible : Text {
                        x: 3px; y: 3px; width: 28px; height: 13px;
                        text: "м"; color: white; font-size: 11px; horizontal-alignment: center;
                    }
                    for tick in root.dem-ticks : Rectangle {
                        visible: dem-footer.scale-visible;
                        x: 34px + tick.fraction * (parent.width - 68px) - 32px;
                        y: 14px; width: 64px; height: 20px;
                        Rectangle { x: 32px; y: 0px; width: 1px; height: 4px; background: white; }
                        Text {
                            x: 0px; y: 4px; width: parent.width; height: 16px;
                            text: tick.text; color: white; font-size: 11px;
                            horizontal-alignment: center; vertical-alignment: center;
                        }
                    }
                    if !dem-footer.scale-visible && root.dem-status != "" : Text {
                        x: 5px; width: parent.width - 10px; height: parent.height;
                        text: root.dem-status; color: white; font-size: 12px;
                        vertical-alignment: center; overflow: elide;
                    }
                }
                // The scale sits across from the service badges and moves
                // above the stacked DEM, attribution and Wiki footers.
                map-scale := MapScaleBar {
                    bar-width: root.scale-bar-width * 1px;
                    label: root.scale-bar-label;
                    x: parent.width - self.width - 8px;
                    y: parent.height - self.height - viewport.footer-overlays - 8px;
                    visible: root.scale-bar-width > 0 && self.y >= 4px &&
                        self.x >= (service-badges.visible ? service-badges.x + service-badges.width + 6px : 6px);
                }
                // The two service badges are independent of every menu and
                // dialog. Reserve only the left-hand corner above attribution.
                service-badges := Rectangle {
                    visible: root.map-chrome-visible && (root.sync-active || root.drop-phase != 0);
                    x: 8px;
                    y: parent.height - self.height - viewport.footer-overlays - 8px;
                    width: (root.sync-active ? 40px : 0px) + (root.drop-phase != 0 ? 40px : 0px) +
                        (root.sync-active && root.drop-phase != 0 ? 6px : 0px);
                    height: self.visible ? 40px : 0px;
                    HorizontalLayout {
                        spacing: 6px;
                        if root.sync-active : ServiceBadge {
                            enabled: root.kit-available && !root.img-busy;
                            label: "FoxySync"; glyph: @image-url("../foxy-slint/ui/icons/folder-sync.svg");
                            clicked => { root.sync-show(); }
                        }
                        if root.drop-phase != 0 : ServiceBadge {
                            enabled: root.kit-available && !root.img-busy && !root.sync-blocked;
                            label: "FoxyDrop"; glyph: @image-url("../foxy-slint/ui/icons/download.svg");
                            clicked => { root.drop-show(); }
                        }
                    }
                }
                if !root.img-busy && root.operation-status == "" &&
                    ((root.img-active && root.img-problem != "") ||
                     (root.local-active && root.tile-pending == 0 && root.tile-ready == 0)) : Button {
                    x: 8px; y: service-badges.y - self.height - 8px;
                    text: "Вместить карту";
                    clicked => { root.fit-map(); }
                }
                if !root.img-busy && root.operation-status == "" &&
                    ((root.img-active && root.img-problem != "") ||
                     (root.local-active && (root.tile-failed > 0 || root.local-limited)) ||
                     (root.xyz-active && (root.online-paused || root.tile-failed > 0))) : Text {
                    x: 8px; y: service-badges.y - 74px; width: parent.width - 16px;
                    height: 22px; color: #a00000; font-size: 13px;
                    overflow: elide; text: root.xyz-active ?
                        (root.online-paused ? "OpenTopoMap: пауза сервера" :
                         root.tile-ready == 0 ? "Тайлы недоступны" : "Часть тайлов недоступна") :
                        root.img-active ? root.img-problem :
                        root.local-limited ? "Слишком много блоков · увеличьте масштаб" : "Ошибка чтения OZF2";
                }

                // Independent vertical tools, with draft actions in column two.
                if root.map-chrome-visible : ToolbarButton {
                    x: 4px; y: 136px;
                    enabled: !root.img-busy; overlay: true;
                    selected: root.tools-open || root.active-tool != 0 || root.draw-count > 0 || root.edit-active;
                    label: "Инструменты"; glyph: @image-url("ui/icons/pencil-sparkles.svg");
                    clicked => { root.tools-open = !root.tools-open; root.object-menu = 0; root.close-map-picker(); }
                }
                if root.map-chrome-visible && root.tools-open : tool-strip := Rectangle {
                    x: 2px; y: 176px;
                    property <length> strip-height: root.edit-active ? 80px : 200px;
                    height: max(0px, min(self.strip-height, service-badges.y - self.y - 6px));
                    width: self.height < self.strip-height ? 56px : 40px;
                    border-radius: 6px; background: MobileTheme.notice; clip: true;
                    TouchArea { }
                    ScrollView {
                        width: parent.width; height: parent.height;
                        horizontal-scrollbar-policy: always-off;
                        vertical-scrollbar-policy: as-needed;
                        content-width: self.visible-width;
                        content-height: tool-strip.strip-height;
                        changed content-x => { if (self.content-x != 0px) { self.content-x = 0px; } }
                        VerticalLayout {
                            x: 0px; y: 0px; width: 40px; height: tool-strip.strip-height;
                            padding: 2px; spacing: 4px;
                            ToolbarButton {
                                enabled: !root.img-busy;
                                selected: root.active-tool == 0;
                                label: "Панорамирование и масштабирование";
                                glyph: @image-url("../foxy-slint/ui/icons/hand.svg");
                                clicked => { root.choose-draw-tool(0); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.kit-available;
                                selected: root.active-tool == 1;
                                label: "Рисование трека";
                                glyph: @image-url("../foxy-slint/ui/icons/pen-tool.svg");
                                clicked => { root.choose-draw-tool(1); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.kit-available && root.draw-count == 0;
                                selected: root.active-tool == 5;
                                label: "Создать путевую точку";
                                glyph: @image-url("../foxy-slint/ui/icons/circle-plus.svg");
                                clicked => { root.choose-draw-tool(5); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.kit-available;
                                selected: root.active-tool == 3;
                                label: "Рисование окружности";
                                glyph: @image-url("../foxy-slint/ui/icons/radius.svg");
                                clicked => { root.choose-draw-tool(3); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.kit-available;
                                selected: root.active-tool == 2;
                                label: "Рисование многоугольника";
                                glyph: @image-url("../foxy-slint/ui/icons/pentagon.svg");
                                clicked => { root.choose-draw-tool(2); }
                            }
                            if root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && !root.edit-dragging;
                                selected: root.active-tool == 4;
                                label: "Редактирование геометрии";
                                glyph: @image-url("ui/icons/spline-pointer.svg");
                                clicked => { root.choose-draw-tool(4); }
                            }
                        }
                    }
                }
                if root.map-chrome-visible && root.tools-open && (root.edit-active ||
                    (root.active-tool > 0 && root.active-tool < 4) || root.draw-count > 0) : tool-actions := Rectangle {
                    x: (service-badges.y - 182px < (root.edit-active ? 80px : 200px)) ? 62px : 46px;
                    y: 176px;
                    property <length> strip-height: root.edit-active ? 160px : 120px;
                    height: max(0px, min(self.strip-height, service-badges.y - self.y - 6px));
                    width: self.height < self.strip-height ? 56px : 40px;
                    border-radius: 6px; background: MobileTheme.notice; clip: true;
                    TouchArea { }
                    ScrollView {
                        width: parent.width; height: parent.height;
                        horizontal-scrollbar-policy: always-off;
                        vertical-scrollbar-policy: as-needed;
                        content-width: self.visible-width;
                        content-height: tool-actions.strip-height;
                        changed content-x => { if (self.content-x != 0px) { self.content-x = 0px; } }
                        VerticalLayout {
                            x: 0px; y: 0px; width: 40px; height: tool-actions.strip-height;
                            padding: 2px; spacing: 4px;
                            if root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.edit-can-undo;
                                label: "Отменить последнее изменение геометрии";
                                glyph: @image-url("../foxy-slint/ui/icons/undo-2.svg");
                                clicked => { root.undo-geometry(); }
                            }
                            if root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.edit-can-delete;
                                label: "Удалить выбранную вершину";
                                glyph: @image-url("../foxy-slint/ui/icons/trash.svg");
                                clicked => { root.delete-geometry-vertex(); }
                            }
                            if root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && !root.edit-dragging;
                                label: "Применить изменения геометрии";
                                glyph: @image-url("ui/icons/check.svg");
                                clicked => { root.finish-geometry(); }
                            }
                            if root.edit-active : ToolbarButton {
                                enabled: !root.img-busy;
                                label: "Отменить редактирование";
                                glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                clicked => { root.cancel-geometry(); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.draw-count > 0;
                                label: "Отменить последнюю точку";
                                glyph: @image-url("../foxy-slint/ui/icons/undo-2.svg");
                                clicked => { root.undo-draw(); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy && root.draw-can-finish;
                                label: "Завершить рисование";
                                glyph: @image-url("ui/icons/check.svg");
                                clicked => { root.finish-draw(); }
                            }
                            if !root.edit-active : ToolbarButton {
                                enabled: !root.img-busy;
                                label: "Отменить черновик";
                                glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                clicked => { root.cancel-draw(); }
                            }
                        }
                    }
                }

                // Only one horizontal command panel is open at a time.
                // The independent vertical tools stay open across commands.
                if root.map-chrome-visible : ToolbarButton {
                    x: 4px; y: 4px; enabled: !root.img-busy || root.command-menu == 1; overlay: true;
                    selected: root.command-menu == 1;
                    label: "Главное меню"; glyph: @image-url("ui/icons/text-align-justify.svg");
                    clicked => { root.command-menu = root.command-menu == 1 ? 0 : 1; root.object-menu = 0; root.close-map-picker(); }
                }
                if root.map-chrome-visible : ToolbarButton {
                    x: 4px; y: 48px; enabled: !root.img-busy || root.command-menu == 2; overlay: true;
                    selected: root.command-menu == 2;
                    label: "Видимость"; glyph: @image-url("ui/icons/eye-dashed.svg");
                    clicked => { root.command-menu = root.command-menu == 2 ? 0 : 2; root.object-menu = 0; root.close-map-picker(); }
                }
                if root.map-chrome-visible : ToolbarButton {
                    x: 4px; y: 92px; enabled: !root.img-busy || root.command-menu == 3; overlay: true;
                    selected: root.command-menu == 3;
                    label: "Редактирование"; glyph: @image-url("ui/icons/square-dashed.svg");
                    clicked => { root.command-menu = root.command-menu == 3 ? 0 : 3; root.object-menu = 0; root.close-map-picker(); }
                }
                if root.map-chrome-visible && root.command-menu != 1 &&
                    (root.operation-line != "" || root.download-active) : Rectangle {
                    x: 44px; y: 4px; width: max(0px, parent.width - 48px); height: 36px;
                    border-radius: 5px; background: MobileTheme.notice; clip: true;
                    Text {
                        x: 8px; width: max(0px, parent.width - (root.download-active ? 88px : 16px));
                        height: parent.height; text: root.operation-line;
                        wrap: no-wrap; overflow: elide; color: MobileTheme.ink;
                        font-size: 13px; vertical-alignment: center;
                    }
                    TouchArea {
                        enabled: !root.img-busy && !root.download-active;
                        clicked => { root.error-notice = root.operation-status; root.dismiss-message(); }
                    }
                    if root.download-active : Button {
                        x: max(0px, parent.width - 76px); y: 2px; width: 74px; height: 32px;
                        text: "Отмена"; clicked => { root.cancel-download(); }
                    }
                }
                if root.map-chrome-visible && root.command-menu == 1 : file-strip := Rectangle {
                    x: 44px; y: 2px; width: viewport.command-strip-width; height: 40px;
                    property <length> compact-width: max(0px, min(36px, (self.width - 46px) / 9));
                    background: MobileTheme.notice; border-radius: 6px; clip: true;
                    TouchArea { }
                    HorizontalLayout {
                        padding: 2px; spacing: 4px;
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Скачать комплект"; glyph: @image-url("../foxy-slint/ui/icons/cloud-download.svg");
                            clicked => { root.choose-remote(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Открыть комплект"; glyph: @image-url("../foxy-slint/ui/icons/map.svg");
                            clicked => { root.choose-kit(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: root.kit-available && !root.img-busy;
                            label: "Геоданные"; glyph: @image-url("../foxy-slint/ui/icons/file-input.svg");
                            clicked => { root.choose-geodata(); }
                        }
                        Rectangle { width: 6px; }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Открыть сессию"; glyph: @image-url("../foxy-slint/ui/icons/folder-open.svg");
                            clicked => { root.open-session(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Сохранить сессию"; glyph: @image-url("../foxy-slint/ui/icons/save.svg");
                            clicked => { root.save-session(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Очистить сессию"; glyph: @image-url("../foxy-slint/ui/icons/eraser.svg");
                            clicked => { root.clear-session(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: root.kit-available && !root.img-busy;
                            running: root.sync-active;
                            label: "FoxySync"; glyph: @image-url("../foxy-slint/ui/icons/folder-sync.svg");
                            clicked => { root.sync-show(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: root.kit-available && !root.img-busy && !root.sync-blocked;
                            running: root.drop-phase != 0;
                            label: "FoxyDrop"; glyph: @image-url("../foxy-slint/ui/icons/download.svg");
                            clicked => { root.drop-show(); }
                        }
                        ToolbarButton {
                            button-width: file-strip.compact-width;
                            enabled: !root.img-busy;
                            label: "Настройки"; glyph: @image-url("../foxy-slint/ui/icons/settings.svg");
                            clicked => { root.settings-open = true; root.dismiss-message(); }
                        }
                    }
                }
                if root.map-chrome-visible && root.command-menu == 2 : visibility-strip := Rectangle {
                    x: 44px; y: 46px; width: viewport.command-strip-width; height: 40px;
                    property <length> compact-width: max(0px, min(36px, (self.width - 36px) / 9));
                    background: MobileTheme.notice; border-radius: 6px; clip: true;
                    TouchArea { }
                    HorizontalLayout {
                        padding: 2px; spacing: 4px;
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: root.grid-available && !root.img-busy;
                            selected: root.grid-available && root.show-grid;
                            label: "Сетка привязки"; glyph: @image-url("../foxy-slint/ui/icons/grid-3x3.svg");
                            clicked => { root.show-grid = !root.show-grid; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: root.grid-available && root.show-grid && !root.img-busy;
                            selected: root.grid-available && root.show-grid && root.show-grid-labels;
                            label: "Подписи сетки"; glyph: @image-url("../foxy-slint/ui/icons/grip.svg");
                            clicked => { root.show-grid-labels = !root.show-grid-labels; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy;
                            selected: root.show-utm-grid;
                            label: "Сетка UTM"; glyph: @image-url("../foxy-slint/ui/icons/grid-2x2.svg");
                            clicked => { root.show-utm-grid = !root.show-utm-grid; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: root.wiki-available && !root.img-busy;
                            selected: root.wiki-available && root.show-wiki;
                            label: "Точки Wiki"; glyph: @image-url("../foxy-slint/ui/icons/map-pin.svg");
                            clicked => { root.show-wiki = !root.show-wiki; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy;
                            selected: root.show-area-labels;
                            label: "Плашки областей"; glyph: @image-url("../foxy-slint/ui/icons/badge-info.svg");
                            clicked => { root.show-area-labels = !root.show-area-labels; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy;
                            selected: root.show-dem;
                            label: "Copernicus DEM"; glyph: @image-url("../foxy-slint/ui/icons/mountain.svg");
                            clicked => { root.show-dem = !root.show-dem; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy;
                            selected: root.track-display-mode != 0;
                            glyph: @image-url("../foxy-slint/ui/icons/palette.svg");
                            label: root.track-display-mode == 0 ? "Цвета треков: по свойствам → радуга" :
                                root.track-display-mode == 1 ? "Цвета треков: радуга → по датам" :
                                "Цвета треков: по датам → по свойствам";
                            mode-caption: root.track-display-mode == 1 ? "Радуга" :
                                root.track-display-mode == 2 ? "Даты" : "";
                            clicked => { root.cycle-track-display(); }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy;
                            selected: root.show-wikimapia;
                            label: "Wikimapia"; glyph: @image-url("../foxy-slint/ui/icons/map-pinned.svg");
                            clicked => { root.show-wikimapia = !root.show-wikimapia; }
                        }
                        ToolbarButton {
                            button-width: visibility-strip.compact-width;
                            enabled: !root.img-busy && root.active-tool == 0;
                            selected: root.search-open;
                            label: "Глобальный поиск"; glyph: @image-url("ui/icons/search.svg");
                            clicked => { root.command-menu = 0; root.object-menu = 0; root.close-map-picker(); root.search-open = true; }
                        }
                    }
                }
                if root.map-chrome-visible && root.command-menu == 3 : edit-strip := Rectangle {
                    x: 44px; y: 90px; width: viewport.command-strip-width; height: 40px;
                    property <length> compact-width: max(0px, min(36px, (self.width - 20px) / 5));
                    background: MobileTheme.notice; border-radius: 6px; clip: true;
                    TouchArea { }
                    HorizontalLayout {
                        padding: 2px; spacing: 4px;
                        ToolbarButton {
                            button-width: edit-strip.compact-width;
                            enabled: root.edit-commands-available && root.can-undo;
                            label: "Отменить действие"; glyph: @image-url("../foxy-slint/ui/icons/undo-2.svg");
                            clicked => { root.history-action(false); }
                        }
                        ToolbarButton {
                            button-width: edit-strip.compact-width;
                            enabled: root.edit-commands-available && root.can-redo;
                            label: "Повторить действие"; glyph: @image-url("../foxy-slint/ui/icons/redo-2.svg");
                            clicked => { root.history-action(true); }
                        }
                        ToolbarButton {
                            button-width: edit-strip.compact-width;
                            enabled: root.edit-commands-available && (root.tracks-any-visible || root.points-any-visible);
                            label: "Выделить все видимые объекты"; glyph: @image-url("../foxy-slint/ui/icons/square-dashed-plus.svg");
                            clicked => { root.select-all-or-clear(true); }
                        }
                        ToolbarButton {
                            button-width: edit-strip.compact-width;
                            enabled: root.edit-commands-available && root.selected-count > 0;
                            label: "Снять выделение"; glyph: @image-url("../foxy-slint/ui/icons/square-dashed-x.svg");
                            clicked => { root.select-all-or-clear(false); }
                        }
                        ToolbarButton {
                            button-width: edit-strip.compact-width;
                            enabled: root.edit-commands-available && root.selected-count > 0;
                            label: "Удалить выделенные объекты"; glyph: @image-url("../foxy-slint/ui/icons/trash-2.svg");
                            clicked => { root.delete-selected(); }
                        }
                    }
                }

                // The picker is confined to its own scrollable bounds.
                // Long taps use the same RowGesture as the floating lists.
                if root.map-pick-open && root.map-chrome-visible && !root.img-busy : pick-panel := Rectangle {
                    width: viewport.picker-width; height: viewport.picker-height;
                    x: viewport.picker-left; y: viewport.picker-top;
                    background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                    border-width: 1px; border-radius: 6px; clip: true;
                    drop-shadow-blur: 7px; drop-shadow-offset-y: 2px; drop-shadow-color: #000000aa;
                    TouchArea { }
                    picker-rows := ListView {
                        x: 4px; y: 4px;
                        width: max(0px, parent.width - 8px - picker-scroll-lane.width);
                        height: max(0px, parent.height - 8px);
                        mouse-drag-pan-enabled: true;
                        vertical-scrollbar-policy: always-off;
                        horizontal-scrollbar-policy: always-off;
                        for item[index] in root.map-pick-rows : Rectangle {
                            height: viewport.picker-row-height;
                            background: item.selected ? MobileTheme.selected : row-touch.pressed ? MobileTheme.pressed : transparent;
                            border-radius: 3px;
                            Image {
                                x: 8px; y: 9px; width: 20px; height: 20px;
                                source: item.kind == 0 ? @image-url("../foxy-slint/ui/icons/square-stack.svg") :
                                    item.kind == 1 ? @image-url("../foxy-slint/ui/icons/circle-plus.svg") :
                                    item.kind == 2 ? @image-url("../foxy-slint/ui/icons/route.svg") :
                                    item.kind == 3 ? @image-url("../foxy-slint/ui/icons/map-pin.svg") :
                                    item.kind == 5 ? @image-url("../foxy-slint/ui/icons/grid-3x3.svg") :
                                    @image-url("../foxy-slint/ui/icons/map-pinned.svg");
                                colorize: item.kind == 2 || item.kind == 3 ? item.marker : MobileTheme.ink;
                            }
                            Text {
                                x: 36px; width: max(0px,parent.width - 48px); height: parent.height;
                                text: item.name; font-size: 15px; color: MobileTheme.ink;
                                vertical-alignment: center; overflow: elide;
                            }
                            Rectangle { y: parent.height - 1px; width: parent.width - 8px; height: 1px; background: MobileTheme.border; }
                            row-touch := RowGesture {
                                width: parent.width; height: parent.height;
                                tap(x,y) => { root.map-pick-row(root.map-pick-token,index,false,x,y); }
                                hold(x,y) => { root.map-pick-row(root.map-pick-token,index,true,x,y); }
                            }
                        }
                    }
                    // Same reserved lane and persistent thumb as the floating
                    // object/map lists; make offscreen candidates discoverable.
                    picker-scroll-lane := Rectangle {
                        x: parent.width - self.width - 4px; y: 4px;
                        width: 10px; height: picker-rows.height;
                        property <length> content-size: root.map-pick-rows.length * viewport.picker-row-height;
                        property <length> limit: max(0px, self.content-size - self.height);
                        property <length> thumb-size: max(min(20px,self.height / 2),
                            self.height * min(1,self.height / max(1px,self.content-size)));
                        visible: self.limit > 0px && self.height > 0px;
                        Rectangle {
                            x: 2px; width: 6px; height: parent.height;
                            border-radius: 3px; background: MobileTheme.scroll-track;
                        }
                        Rectangle {
                            x: 2px; width: 6px; height: parent.thumb-size;
                            y: parent.limit > 0px ? (parent.height - self.height) *
                                (max(0px,min(-picker-rows.content-y,parent.limit)) / parent.limit) : 0px;
                            border-radius: 3px; background: MobileTheme.scroll-thumb;
                        }
                    }
                }
                if root.map-reference-open && root.map-chrome-visible && !root.img-busy : ref-strip := Rectangle {
                    width: max(0px, min(260px, viewport.width - 12px)); height: 76px;
                    property <length> finger-x: root.context-x * 1px - viewport.absolute-position.x;
                    property <length> finger-y: root.context-y * 1px - viewport.absolute-position.y;
                    x: viewport.adjacent-x(self.width, self.finger-x);
                    y: viewport.adjacent-y(self.width, self.height, self.finger-y);
                    background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                    border-width: 1px; border-radius: 6px;
                    TouchArea { }
                    VerticalLayout {
                        padding: 4px; spacing: 2px;
                        Text { height: 22px; text: root.map-reference-text; color: MobileTheme.ink;
                            font-size: 13px; overflow: elide; horizontal-alignment: center; vertical-alignment: center; }
                        HorizontalLayout {
                            alignment: center; spacing: 5px;
                            ListIcon { width: 40px; glyph: @image-url("../foxy-slint/ui/icons/square-stack.svg");
                                label: "Копировать координаты"; clicked => { root.map-reference-action(0); } }
                            ListIcon { width: 40px; glyph: @image-url("../foxy-slint/ui/icons/scan-eye.svg");
                                label: "В центр"; clicked => { root.map-reference-action(1); } }
                            ListIcon { width: 40px; glyph: @image-url("../foxy-slint/ui/icons/circle-plus.svg");
                                label: "Создать WPT здесь"; clicked => { root.map-reference-action(2); } }
                        }
                    }
                }
                if root.object-menu > 0 && !root.img-busy && !root.settings-open &&
                        !root.sync-open && !root.drop-open && !root.prop-open && !root.upload-open && root.point-dialog == 0 : context-strip := Rectangle {
                    property <bool> single-point: root.context-count == 1 && !root.context-has-tracks;
                    property <bool> pair: root.context-count == 2 && !root.context-has-tracks;
                    property <bool> single-track: root.context-count == 1 && root.context-has-tracks;
                    property <bool> extra-track-actions: self.single-track &&
                        (root.context-tracklist || root.context-split || root.context-convert);
                    // Count every visible button, including disabled commands,
                    // and reserve a separate slot for the group selection count.
                    property <bool> show-upload: !root.sync-active && !root.sync-blocked;
                    property <int> icon-count: 3 + (self.show-upload ? 1 : 0) + (root.context-count == 1 ? 2 : 0)
                        + (self.single-point || self.pair ? 1 : 0)
                        + (root.context-simplify ? 1 : 0) + (self.single-track ? 1 : 0)
                        + (self.extra-track-actions ? 2 : 0) + (root.context-merge ? 1 : 0)
                        + (root.context-convert ? 1 : 0) + (self.single-track ? 1 : 0);
                    property <length> count-width: root.context-count > 1 ?
                        (root.context-count < 1000 ? 34px : root.context-count < 10000 ? 44px : 66px) : 0px;
                    property <int> gap-count: self.icon-count - 1 + (root.context-count > 1 ? 1 : 0);
                    property <length> icon-gap: viewport.width < 400px ? 2px : 4px;
                    width: max(0px, min(viewport.width - 12px, root.object-menu == 1 ?
                        (8px + self.icon-count * 40px + self.icon-gap * self.gap-count + self.count-width) : 304px));
                    // Use full-size buttons where possible and share the available
                    // width evenly on narrow screens instead of wrapping a row.
                    property <length> icon-side: max(0px, min(40px, (self.width - 8px -
                        self.icon-gap * self.gap-count - self.count-width) / self.icon-count));
                    height: root.object-menu == 1 ? 48px : root.object-menu == 2 ? 92px : 172px;
                    property <length> finger-x: root.context-x * 1px - viewport.absolute-position.x;
                    property <length> finger-y: root.context-y * 1px - viewport.absolute-position.y;
                    x: viewport.adjacent-x(self.width, self.finger-x);
                    y: viewport.adjacent-y(self.width, self.height, self.finger-y);
                    background: MobileTheme.surface; border-color: MobileTheme.panel-border; border-width: 1px; border-radius: 6px;
                    drop-shadow-blur: 7px; drop-shadow-offset-y: 2px; drop-shadow-color: #000000aa;
                    // Isolate only the strip, not the surrounding list/map.
                    TouchArea { }
                    if root.object-menu == 1 : HorizontalLayout {
                        x: 0px; y: 0px; width: parent.width; height: 48px;
                        padding: 4px; spacing: context-strip.icon-gap;
                        if root.context-count == 1 : ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/settings.svg");
                            label: "Свойства";
                            clicked => { root.open-properties(); }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: root.context-count == 1 && !root.context-has-tracks ?
                                @image-url("../foxy-slint/ui/icons/diamond-plus.svg") :
                                @image-url("../foxy-slint/ui/icons/scan-eye.svg");
                            label: "В центр";
                            clicked => { root.center-context(); }
                        }
                        if context-strip.single-track : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("ui/icons/spline-pointer.svg");
                            label: "Редактировать геометрию";
                            enabled: root.context-geometry && !root.edit-active && root.draw-count == 0;
                            clicked => { root.edit-geometry(); }
                        }
                        if context-strip.extra-track-actions : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/list.svg"); label: "Список точек";
                            enabled: root.context-tracklist;
                            clicked => { root.open-track-list(); }
                        }
                        if root.context-merge : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/git-merge.svg"); label: "Объединить треки";
                            enabled: root.context-merge;
                            clicked => { root.merge-tracks(); }
                        }
                        if context-strip.extra-track-actions : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/git-graph.svg"); label: "Разделить по сегментам";
                            enabled: root.context-split;
                            clicked => { root.split-segments(); }
                        }
                        if root.context-simplify : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/funnel.svg");
                            label: "Упростить треки";
                            clicked => { root.simplify-tracks(); }
                        }
                        if root.context-has-tracks && root.context-count == 1 : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/broom-sparkles.svg");
                            label: "Очистить трек"; enabled: root.context-cleanup;
                            clicked => { root.cleanup-track(); }
                        }
                        if root.context-convert : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/route.svg"); label: "В трек";
                            clicked => { root.convert-area(); }
                        }
                        if context-strip.single-track : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("icons/copy.svg");
                            label: "Копировать трек";
                            clicked => { root.copy-track(); }
                        }
                        if context-strip.single-point : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/circle-arrow-up-right-exit.svg");
                            label: "Проекция WPT";
                            clicked => { root.open-projection(); }
                        }
                        if context-strip.pair : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/ruler.svg");
                            label: "Измерение между точками";
                            clicked => { root.measure-points(); }
                        }
                        if context-strip.single-point : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/square-stack.svg");
                            label: "Копировать координаты";
                            clicked => { root.object-menu = 3; }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/save.svg"); label: "Export";
                            clicked => { root.export-to-file = false; root.object-menu = 2; }
                        }
                        if context-strip.show-upload : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/cloud-upload.svg");
                            label: "Отправить на FTP";
                            clicked => { root.open-upload(); }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/trash.svg"); label: "Удалить";
                            clicked => { root.delete-context(); }
                        }
                        if root.context-count > 1 : Text {
                            width: context-strip.count-width; overflow: elide;
                            text: root.context-count; font-size: 15px; color: MobileTheme.ink;
                            horizontal-alignment: center; vertical-alignment: center;
                        }
                    }
                    if root.object-menu == 3 : VerticalLayout {
                        padding: 5px; spacing: 4px;
                        HorizontalLayout {
                            Text { text: "Копировать координаты"; color: MobileTheme.ink; vertical-alignment: center; }
                            ListIcon { width: 36px; height: 36px; glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                label: "Закрыть"; clicked => { root.object-menu = 0; } }
                        }
                        for format[index] in ["D°D° · Градусы", "D°M.M' · Градусы и минуты", "D°M'S.S\" · Градусы, минуты, секунды"] : Button {
                            min-height: 36px; text: format;
                            clicked => { root.copy-coordinates(index); }
                        }
                    }
                    if root.object-menu == 2 : VerticalLayout {
                        padding: 5px; spacing: 4px;
                        HorizontalLayout {
                            spacing: 3px;
                            ExportChoiceButton {
                                label: "Поделиться"; active: !root.export-to-file;
                                clicked => { root.export-to-file = false; }
                            }
                            ExportChoiceButton {
                                label: "Сохранить"; active: root.export-to-file;
                                clicked => { root.export-to-file = true; }
                            }
                        }
                        HorizontalLayout {
                            spacing: 3px;
                            for format in root.export-formats : ExportChoiceButton {
                                label: format.label;
                                clicked => { root.export-objects(format.code,root.export-to-file); }
                            }
                        }
                    }
                }
                if root.sync-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    sync-panel := Rectangle {
                        width: min(410px, max(0px, parent.width - 16px));
                        height: min(max(380px, sync-layout.preferred-height), min(520px, max(0px, parent.height - 16px)));
                        x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        sync-layout := VerticalLayout {
                            padding: 14px; spacing: 10px;
                            HorizontalLayout {
                                height: 36px;
                                Text { text: "FoxySync"; color: MobileTheme.ink; font-size: 22px;
                                    font-weight: 600; vertical-alignment: center; horizontal-stretch: 1; }
                                Button { text: "×"; width: 36px; accessible-label: "Закрыть";
                                    clicked => { root.sync-forget-armed = false; root.sync-open = false; } }
                            }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            ScrollView {
                                vertical-stretch: 1; min-height: 36px; min-width: 0px;
                                preferred-height: sync-content.preferred-height;
                                horizontal-scrollbar-policy: always-off;
                                content-width: max(0px, self.width - 10px);
                                sync-content := VerticalLayout {
                                    padding: 4px; spacing: 10px;
                                    Text { text: root.sync-folder; color: MobileTheme.label; wrap: word-wrap; }
                                    Text { text: "Роль"; color: MobileTheme.ink; font-size: 17px; }
                                    ComboBox {
                                        min-height: 44px;
                                        model: ["Оперативный картограф", "Координатор поиска"];
                                        current-index: root.sync-role;
                                        enabled: !root.sync-active && !root.img-busy;
                                        selected(s) => { root.sync-role = self.current-index; root.sync-forget-armed = false; }
                                    }
                                    if root.sync-role == 0 : VerticalLayout {
                                        spacing: 5px;
                                        Text { text: "IP координатора"; color: MobileTheme.ink; }
                                        LineEdit {
                                            min-height: 44px;
                                            enabled: !root.sync-active && !root.img-busy;
                                            text <=> root.sync-peer-ip;
                                            placeholder-text: "Автоматический поиск";
                                        }
                                        Text { text: "Пустое поле — автоматический поиск в локальной сети.";
                                            color: MobileTheme.muted; font-size: 13px; wrap: word-wrap; }
                                    }
                                    if root.sync-role == 1 : VerticalLayout {
                                        spacing: 5px;
                                        Text { text: "Мой IP-адрес"; color: MobileTheme.ink; }
                                        HorizontalLayout {
                                            spacing: 8px;
                                            ComboBox {
                                                min-height: 44px; horizontal-stretch: 1;
                                                model: root.sync-ips;
                                                current-index: root.sync-ip-index;
                                                enabled: !root.sync-active && !root.img-busy;
                                                selected(s) => { root.sync-ip-index = self.current-index; }
                                            }
                                            Button { min-height: 44px; text: "Обновить";
                                                enabled: !root.sync-active && !root.img-busy;
                                                clicked => { root.sync-refresh(); } }
                                        }
                                    }
                                    Text { text: root.sync-status; color: root.sync-phase == 3 ? MobileTheme.success : MobileTheme.label; wrap: word-wrap; }
                                    if root.sync-code != "" : VerticalLayout {
                                        spacing: 8px;
                                        Text { text: "Сравните код на обоих устройствах"; color: MobileTheme.ink; wrap: word-wrap; }
                                        Text { text: root.sync-code; color: MobileTheme.warning; font-size: 28px;
                                            horizontal-alignment: center; font-weight: 600; }
                                        Button { min-height: 44px; enabled: !root.sync-confirmed && !root.img-busy;
                                            text: root.sync-confirmed ? "Код подтверждён" : "Код совпадает";
                                            clicked => { root.sync-confirm(root.sync-code); } }
                                    }
                                    if root.sync-pinned && !root.sync-active : HorizontalLayout {
                                        alignment: center;
                                        Button {
                                            min-height: 44px; horizontal-stretch: 0; enabled: !root.img-busy;
                                            text: root.sync-forget-armed
                                                ? "Подтвердить сброс сопряжения"
                                                : "Забыть сопряжённое устройство";
                                            clicked => {
                                                if (root.sync-forget-armed) { root.sync-forget(); }
                                                else { root.sync-forget-armed = true; }
                                            }
                                        }
                                    }
                                    if root.sync-details != "" : Text { text: root.sync-details; color: MobileTheme.warning; wrap: word-wrap; }
                                    if root.sync-events != "" : Text { text: root.sync-events; color: MobileTheme.label; wrap: word-wrap; }
                                    if root.operation-status != "" : Text { text: root.operation-status; color: MobileTheme.muted; wrap: word-wrap; }
                                    Rectangle { vertical-stretch: 1; }
                                }
                            }
                            HorizontalLayout {
                                spacing: 8px;
                                Rectangle { horizontal-stretch: 1; }
                                Button { min-height: 44px; min-width: 82px; horizontal-stretch: 0;
                                    enabled: !root.sync-stopping && !root.img-busy;
                                    text: root.sync-stopping ? "Остановка…" : root.sync-active ? "Остановить" : "Старт";
                                    clicked => { if (root.sync-active) { root.sync-stop(); } else { root.sync-start(); } }
                                }
                                Button { min-height: 44px; min-width: 82px; horizontal-stretch: 0;
                                    text: "Закрыть";
                                    clicked => { root.sync-forget-armed = false; root.sync-open = false; }
                                }
                            }
                        }
                    }
                }
                if root.drop-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    drop-panel := Rectangle {
                        width: min(536px, max(0px, parent.width - 12px));
                        height: min(max(180px, drop-layout.preferred-height), max(0px, parent.height - 12px));
                        x: (parent.width - self.width) / 2;
                        y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        drop-layout := VerticalLayout {
                            padding: 14px; spacing: 10px;
                            HorizontalLayout {
                                height: 36px;
                                Text { text: "FoxyDrop"; color: MobileTheme.ink; font-size: 22px;
                                    font-weight: 600; vertical-alignment: center; horizontal-stretch: 1; }
                                Button { text: "×"; width: 36px; accessible-label: "Закрыть";
                                    clicked => { root.drop-open = false; } }
                            }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            ScrollView {
                                vertical-stretch: 1;
                                min-height: 36px; preferred-height: drop-content.preferred-height;
                                horizontal-scrollbar-policy: always-off;
                                content-width: max(0px, self.width - 10px);
                                drop-content := VerticalLayout {
                                    padding: 4px; spacing: 10px;
                                    HorizontalLayout {
                                        spacing: 8px; min-height: max(28px, drop-folder-label.preferred-height);
                                        Text { text: "Папка приёма"; color: MobileTheme.ink; font-size: 17px;
                                            vertical-alignment: center; }
                                        drop-folder-label := Text { text: root.drop-folder; color: MobileTheme.label; font-size: 15px;
                                            horizontal-stretch: 1; min-width: 0px;
                                            vertical-alignment: center; wrap: word-wrap; }
                                    }
                                    if root.drop-phase == 0 : HorizontalLayout {
                                        spacing: 8px; min-height: 44px;
                                        Rectangle { horizontal-stretch: 1; }
                                        ComboBox {
                                            width: min(184px, max(96px, drop-panel.width - 156px));
                                            min-height: 44px;
                                            model: root.drop-ips;
                                            current-index: root.drop-ip-index;
                                            selected(s) => { root.drop-ip-index = self.current-index;
                                                root.drop-select(self.current-index); }
                                        }
                                        Button { min-height: 44px; width: 92px; text: "Обновить";
                                            clicked => { root.drop-refresh(); } }
                                        Rectangle { horizontal-stretch: 1; }
                                    }
                                    if root.drop-phase == 0 && root.drop-ips.length == 0 : Text {
                                        text: "Нет доступных IPv4-адресов. Подключитесь к локальной сети и обновите список.";
                                        color: MobileTheme.warning; wrap: word-wrap;
                                    }
                                    if root.drop-phase == 2 : VerticalLayout {
                                        spacing: 8px;
                                        Text { text: root.drop-url; color: MobileTheme.ink; horizontal-alignment: center;
                                            font-size: 18px; wrap: word-wrap; }
                                        Rectangle {
                                            height: min(224px, self.width);
                                            Image {
                                                width: parent.height; height: parent.height;
                                                x: (parent.width - self.width) / 2; y: 0px;
                                                source: root.drop-qr; image-fit: contain; image-rendering: pixelated;
                                            }
                                        }
                                    }
                                    Text { color: root.drop-phase == 2 ? MobileTheme.success : MobileTheme.label; font-size: 15px;
                                        text: root.drop-phase == 2 ? "Ожидание файлов" : root.drop-phase == 1 ? "Запуск…" :
                                              root.drop-phase == 3 ? "Завершение приёма…" : "Сервер остановлен";
                                        wrap: word-wrap;
                                    }
                                    Text { text: "Получено файлов: " + root.drop-saved; color: MobileTheme.ink; font-size: 15px; }
                                    if root.drop-error != "" : Text { text: root.drop-error; color: MobileTheme.warning; wrap: word-wrap; }
                                    Text { text: "Приём без авторизации — используйте доверенную локальную сеть.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap; }
                                    Text { text: "Закрытие окна не останавливает сервер.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap; }
                                }
                            }
                            HorizontalLayout {
                                height: 42px; spacing: 0px;
                                Rectangle { horizontal-stretch: 1; }
                                Button {
                                    width: 172px;
                                    enabled: root.drop-phase != 3 && (root.drop-phase != 0 || root.drop-ip-index >= 0);
                                    text: root.drop-phase == 0 ? "Запустить" : root.drop-phase == 3 ? "Остановка…" : "Остановить";
                                    clicked => { if (root.drop-phase == 0) { root.drop-start(); } else { root.drop-stop(); } }
                                }
                                Rectangle { horizontal-stretch: 1; }
                            }
                        }
                    }
                }
                // The rest of the map stays interactive; only this overlay consumes taps.
                if root.search-open && root.map-chrome-visible && root.active-tool == 0 && !root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && !root.upload-open && root.point-dialog == 0 : Rectangle {
                    x: 44px; y: 4px;
                    width: min(280px, max(0px, parent.width - self.x - 4px));
                    property <length> header-height: 65px + (root.search-img-status == "" ? 0px : 35px);
                    height: min(max(0px,parent.height - self.y - 4px),
                        min(self.header-height + 6px + root.search-rows.length * 52px,
                            max(self.header-height + 6px,parent.height * (parent.width > parent.height ? 0.65 : 0.45))));
                    background: MobileTheme.surface;
                    border-width: 1px; border-color: MobileTheme.panel-border; border-radius: 5px;
                    clip: true;
                    TouchArea { scroll-event(event) => { return accept; } }
                    search-focus := FocusScope { width: 0px; height: 0px; }
                    VerticalLayout {
                        padding: 3px; spacing: 2px;
                        HorizontalLayout {
                            height: 36px; spacing: 3px;
                            search-input := LineEdit {
                                text <=> root.search-query;
                                placeholder-text: "Глобальный поиск";
                                min-width: 0px; horizontal-stretch: 1;
                            }
                            ToolbarButton {
                                button-width: 34px;
                                label: "Закрыть поиск"; glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                clicked => { root.search-open = false; }
                            }
                        }
                        Text {
                            height: 24px; color: MobileTheme.secondary; font-size: 12px;
                            vertical-alignment: center; overflow: elide;
                            text: root.search-status == 0 ? "Введите не менее двух символов" :
                                root.search-status == 1 ? "Поиск…" :
                                root.search-status == 3 ? "Ошибка поиска" :
                                root.search-total == 0 ? "Ничего не найдено" : "Результатов: " + root.search-total;
                        }
                        if root.search-img-status != "" : Text {
                            height: 33px; color: MobileTheme.secondary; font-size: 11px;
                            wrap: word-wrap; overflow: elide; text: root.search-img-status;
                        }
                        search-results := ListView {
                            min-height: 0px; vertical-stretch: 1;
                            vertical-scrollbar-policy: as-needed;
                            mouse-drag-pan-enabled: true;
                            for hit[index] in root.search-rows : Rectangle {
                                height: 52px;
                                row-card := Rectangle {
                                    property <bool> has-action: hit.expandable || hit.can-fit;
                                    property <length> inset: hit.member == "" ? 0px : 8px;
                                    width: max(0px,parent.width - 10px); height: parent.height - 1px;
                                    border-radius: 3px; background: MobileTheme.page;
                                    border-width: 1px;
                                    border-color: index == root.search-active-row && hit.navigable ?
                                        MobileTheme.active-border : MobileTheme.row-divider;
                                    SearchCategoryIcon {
                                        category: hit.category; colorize: MobileTheme.ink;
                                        width: 20px; height: 20px; x: 4px + row-card.inset;
                                        y: (parent.height - self.height) / 2;
                                    }
                                    VerticalLayout {
                                        x: 28px + row-card.inset; y: 3px;
                                        width: max(0px,parent.width - self.x - (row-card.has-action ? 38px : 4px));
                                        height: parent.height - 6px; spacing: 0px;
                                        Text {
                                            text: hit.title; color: MobileTheme.ink;
                                            font-size: 13px; overflow: elide; vertical-alignment: center;
                                        }
                                        HorizontalLayout {
                                            spacing: 3px;
                                            Text {
                                                text: hit.distance; font-size: 11px;
                                                color: MobileTheme.dark ? hit.distance-dark : hit.distance-light;
                                                horizontal-stretch: 0;
                                            }
                                            Text {
                                                text: hit.detail; color: MobileTheme.secondary;
                                                font-size: 11px; overflow: elide; min-width: 0px; horizontal-stretch: 1;
                                            }
                                        }
                                        if hit.description != "" : Text {
                                            text: hit.description; color: MobileTheme.secondary;
                                            font-size: 10px; overflow: elide;
                                        }
                                    }
                                    if row-card.has-action : Rectangle {
                                        x: parent.width - 35px; y: (parent.height - 30px) / 2;
                                        width: 32px; height: 30px; border-radius: 4px;
                                        background: MobileTheme.control;
                                        Image {
                                            width: 20px; height: 20px;
                                            source: hit.expandable ?
                                                (hit.expanded ? @image-url("../foxy-slint/ui/icons/circle-chevron-up.svg") :
                                                    @image-url("../foxy-slint/ui/icons/circle-chevron-down.svg")) :
                                                @image-url("../foxy-slint/ui/icons/scan-eye.svg");
                                            colorize: MobileTheme.ink;
                                        }
                                    }
                                    TouchArea {
                                        enabled: hit.navigable;
                                        property <string> pressed-revision;
                                        property <int> pressed-row: -1;
                                        property <string> pressed-member;
                                        property <bool> pressed-fit;
                                        property <length> down-x;
                                        property <length> down-y;
                                        property <bool> moved-away;
                                        pointer-event(event) => {
                                            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                                                self.pressed-revision = hit.revision;
                                                self.pressed-row = hit.row;
                                                self.pressed-member = hit.member;
                                                self.pressed-fit = hit.can-fit && !hit.expandable && self.mouse-x >= self.width - 36px;
                                                self.down-x = self.mouse-x; self.down-y = self.mouse-y; self.moved-away = false;
                                            }
                                            if (event.kind == PointerEventKind.cancel) { self.moved-away = true; }
                                        }
                                        moved => {
                                            if (self.pressed && (self.mouse-x - self.down-x > 6px || self.down-x - self.mouse-x > 6px ||
                                                self.mouse-y - self.down-y > 6px || self.down-y - self.mouse-y > 6px)) { self.moved-away = true; }
                                        }
                                        clicked => {
                                            if (!self.moved-away && self.mouse-x - self.down-x <= 6px && self.down-x - self.mouse-x <= 6px &&
                                                self.mouse-y - self.down-y <= 6px && self.down-y - self.mouse-y <= 6px &&
                                                self.pressed-revision == hit.revision && self.pressed-row == hit.row &&
                                                self.pressed-member == hit.member) {
                                                root.search-active-row = index;
                                                search-focus.focus();
                                                root.search-navigate(hit.revision,hit.row,hit.member,self.pressed-fit);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if root.show-wikimapia && root.wm-selected && root.map-chrome-visible && root.active-tool == 0 && !root.img-busy : Rectangle {
                    width: min(400px, max(0px, parent.width - 16px));
                    height: min(288px, max(0px, parent.height - 16px));
                    x: (parent.width - self.width) / 2;
                    y: (parent.height - self.height) / 2;
                    background: MobileTheme.surface; border-width: 1px;
                    border-color: MobileTheme.separator; border-radius: 6px; clip: true;
                    TouchArea { }
                    VerticalLayout {
                        padding: 10px; spacing: 8px;
                        Text {
                            text: root.wm-title == "" ? "Wikimapia" : root.wm-title;
                            color: MobileTheme.ink; font-size: 18px; font-weight: 600;
                            wrap: word-wrap; overflow: elide; max-height: 54px;
                            vertical-stretch: 0;
                        }
                        Rectangle { height: 1px; background: MobileTheme.separator; }
                        ScrollView {
                            vertical-stretch: 1;
                            content-width: max(0px, self.width - 10px);
                            VerticalLayout {
                                padding: 2px;
                                Text {
                                    text: root.wm-detail-text;
                                    color: MobileTheme.ink; font-size: 15px; wrap: word-wrap;
                                    vertical-stretch: 0;
                                }
                            }
                        }
                        HorizontalLayout {
                            spacing: 8px;
                            Button { text: "На сайте"; min-height: 40px; clicked => { root.wm-open(); } }
                            Button { text: "Закрыть"; min-height: 40px; clicked => { root.wm-close(); } }
                        }
                    }
                }
                if root.settings-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    settings-panel := Rectangle {
                        width: min(410px, max(0px, parent.width - 16px));
                        height: min(540px, max(0px, parent.height - 16px));
                        x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        VerticalLayout {
                            padding: 14px; spacing: 10px;
                            HorizontalLayout {
                                height: 36px; spacing: 8px;
                                Text {
                                    text: "Настройки"; color: MobileTheme.ink; font-size: 22px;
                                    font-weight: 600; vertical-alignment: center; horizontal-stretch: 1;
                                }
                                Button { text: "×"; width: 36px; enabled: !root.img-busy; accessible-label: "Закрыть";
                                    clicked => { root.set-simplify-tolerance(root.simplify-tenths); root.settings-open = false; }
                                }
                            }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            ScrollView {
                                vertical-stretch: 1; min-height: 36px; min-width: 0px;
                                horizontal-scrollbar-policy: always-off;
                                content-width: max(0px, self.width - 10px);
                                VerticalLayout {
                                    padding: 4px; spacing: 10px;
                                    HorizontalLayout {
                                        vertical-stretch: 0; spacing: 10px;
                                        Text { text: "Тема"; color: MobileTheme.ink; font-size: 17px;
                                            vertical-alignment: center; }
                                        ComboBox {
                                            min-height: 44px; horizontal-stretch: 1;
                                            model: ["Тёмная", "Светлая", "Системная"];
                                            current-index: root.theme-mode;
                                            enabled: !root.img-busy;
                                            selected => { root.theme-mode = self.current-index; root.set-theme(self.current-index); }
                                        }
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "Рабочая папка"; color: MobileTheme.ink; font-size: 17px; }
                                    Text { vertical-stretch: 0;
                                        text: root.workspace-name; color: MobileTheme.label;
                                        font-size: 15px; wrap: word-wrap;
                                    }
                                    Button { min-height: 44px; vertical-stretch: 0;
                                        text: root.workspace-configured ? "Изменить папку…" : "Выбрать / создать папку…";
                                        enabled: !root.img-busy;
                                        clicked => { root.choose-root(); }
                                    }
                                    Text { vertical-stretch: 0;
                                        text: "Выберите папку Foxyxplorer внутри Документов. Если её нет, выберите Документы для создания папки и подтвердите доступ к ней.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap;
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "Карта Garmin IMG"; color: MobileTheme.ink; font-size: 17px; }
                                    Text { vertical-stretch: 0;
                                        text: root.configured-img-name; color: MobileTheme.label;
                                        font-size: 15px; wrap: word-wrap;
                                    }
                                    HorizontalLayout { vertical-stretch: 0;
                                        spacing: 8px;
                                        Button { min-height: 44px; vertical-stretch: 0;
                                            text: "Выбрать IMG…";
                                            enabled: root.workspace-configured && !root.img-busy;
                                            clicked => { root.choose-img(); }
                                        }
                                        Button { min-height: 44px; vertical-stretch: 0;
                                            text: "Отключить";
                                            enabled: root.img-configured && !root.img-busy;
                                            clicked => { root.clear-img(); }
                                        }
                                    }
                                    Text { vertical-stretch: 0;
                                        text: "IMG открывается автоматически при запуске. Без IMG используется ESRI World Imagery.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap;
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "Допуск упрощения"; color: MobileTheme.ink; font-size: 17px; }
                                    HorizontalLayout {
                                        vertical-stretch: 0; spacing: 10px;
                                        Slider {
                                            minimum: 1; maximum: 100; step: 1; height: 40px;
                                            horizontal-stretch: 1;
                                            value <=> root.simplify-tenths;
                                            enabled: !root.img-busy;
                                            released(value) => { root.set-simplify-tolerance(value); }
                                        }
                                        Text {
                                            width: 82px; height: 40px;
                                            text: "" + (round(root.simplify-tenths) / 10) + " м";
                                            vertical-alignment: center; horizontal-alignment: right;
                                            font-size: 17px; color: MobileTheme.ink;
                                        }
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "Wikimapia"; color: MobileTheme.ink; font-size: 17px; }
                                    Button { min-height: 44px; vertical-stretch: 0;
                                        text: "Личный ключ Wikimapia…";
                                        enabled: !root.img-busy;
                                        clicked => { root.edit-wikimapia(); }
                                    }
                                    Text { vertical-stretch: 0;
                                        text: "При включении слоя границы видимой области карты передаются Wikimapia по HTTPS.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap;
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "FTP · геоданные"; color: MobileTheme.ink; font-size: 17px; }
                                    Button { min-height: 44px; vertical-stretch: 0;
                                        text: "FTP-профиль…";
                                        enabled: !root.img-busy;
                                        clicked => { root.edit-ftp(); }
                                    }
                                    Text { vertical-stretch: 0;
                                        text: "FTP используется для загрузки и отправки геоданных. Комплект скачивается по HTTPS. Обычный FTP не шифруется.";
                                        color: MobileTheme.muted; font-size: 13px; wrap: word-wrap;
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    Text { vertical-stretch: 0; text: "О программе"; color: MobileTheme.ink; font-size: 17px; }
                                    Text { vertical-stretch: 0;
                                        text: root.about-version; color: MobileTheme.label; font-size: 15px;
                                    }
                                    Button { min-height: 44px; vertical-stretch: 0;
                                        text: "Лицензии и источники карт…";
                                        enabled: !root.img-busy;
                                        clicked => { root.open-licenses(); }
                                    }
                                    HorizontalLayout { vertical-stretch: 0; spacing: 10px;
                                        Button { min-height: 44px; horizontal-stretch: 1;
                                            text: "GitHub"; enabled: !root.img-busy;
                                            clicked => { root.open-link("https://github.com/grantbor/FoxyXplorer"); }
                                        }
                                        Button { min-height: 44px; horizontal-stretch: 1;
                                            text: "Мануал"; enabled: !root.img-busy;
                                            clicked => { root.open-link("https://github.com/grantbor/FoxyXplorer/blob/main/docs/user-guide.md"); }
                                        }
                                    }
                                    Button { min-height: 44px; vertical-stretch: 0;
                                        text: root.update-busy ? "Проверка обновлений…" : "Проверить обновление";
                                        enabled: !root.update-busy && !root.img-busy;
                                        clicked => { root.check-update(); }
                                    }
                                    if root.update-status != "" : Text { vertical-stretch: 0;
                                        text: root.update-status; wrap: word-wrap;
                                        color: MobileTheme.label; font-size: 13px;
                                    }
                                    if root.update-available : Button { min-height: 44px; vertical-stretch: 0;
                                        text: "Открыть страницу релиза";
                                        enabled: !root.img-busy;
                                        clicked => { root.open-link("https://github.com/grantbor/FoxyXplorer/releases/latest"); }
                                    }
                                    Rectangle { height: 1px; background: MobileTheme.separator; }
                                    if root.operation-status != "" : Text { vertical-stretch: 0;
                                        text: root.operation-status; wrap: word-wrap;
                                        color: MobileTheme.warning; font-size: 13px;
                                    }
                                    Rectangle { vertical-stretch: 1; }
                                }
                            }
                            Button {
                                min-height: 44px;
                                text: "Закрыть"; enabled: !root.img-busy;
                                clicked => { root.set-simplify-tolerance(root.simplify-tenths); root.settings-open = false; }
                            }
                        }
                    }
                }
                // Licenses and map sources reader, opened from Settings → About.
                if root.licenses-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    licenses-panel := Rectangle {
                        width: min(560px, max(0px, parent.width - 16px));
                        height: min(620px, max(0px, parent.height - 16px));
                        x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        VerticalLayout {
                            padding: 14px; spacing: 10px;
                            HorizontalLayout {
                                height: 36px; spacing: 8px;
                                Text {
                                    text: "Источники данных и лицензии"; color: MobileTheme.ink; font-size: 22px;
                                    font-weight: 600; vertical-alignment: center; horizontal-stretch: 1;
                                    overflow: elide;
                                }
                                Button { text: "×"; width: 36px; accessible-label: "Назад";
                                    clicked => { root.licenses-back(); }
                                }
                            }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            ScrollView {
                                vertical-stretch: 1; min-height: 36px; min-width: 0px;
                                horizontal-scrollbar-policy: always-off;
                                content-width: max(0px, self.width - 10px);
                                license-body := VerticalLayout {
                                    padding: 4px;
                                    Text {
                                        text: root.licenses-contents;
                                        color: MobileTheme.label; font-size: 14px; wrap: word-wrap;
                                    }
                                }
                            }
                            Button {
                                min-height: 44px;
                                text: "Назад к программе"; enabled: !root.img-busy;
                                clicked => { root.licenses-back(); }
                            }
                        }
                    }
                }
                // Review uses the original TrackTable source rows. It is not
                // a second geodata editor; the controller owns the revision.
                if root.point-dialog == 3 : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066; visible: !root.review-map-only;
                    TouchArea { }
                    review-panel := Rectangle {
                        width: min(780px, max(0px, parent.width - 16px));
                        height: min(500px, max(0px, parent.height - 16px));
                        x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        VerticalLayout {
                            padding: 10px; spacing: 6px;
                            HorizontalLayout {
                                spacing: 8px;
                                VerticalLayout {
                                    horizontal-stretch: 1; min-width: 0px; spacing: 2px;
                                    Text { text: root.review-kind; color: MobileTheme.ink; font-size: 18px; font-weight: 600; overflow: elide; }
                                    Text { text: root.review-name; color: MobileTheme.label; font-size: 14px; overflow: elide; }
                                }
                                ListIcon { glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                    label: "Закрыть"; width: 36px; height: 36px;
                                    enabled: !root.img-busy; clicked => { root.review-close(); } }
                            }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            if root.review-notice != "" : ScrollView {
                                height: min(64px, max(24px, report.preferred-height + 6px));
                                content-width: max(0px, self.width - 8px);
                                content-height: max(self.height, report.preferred-height);
                                horizontal-scrollbar-policy: always-off;
                                report := Text { x: 2px; y: 0px; width: max(0px, parent.width - 4px);
                                    height: self.preferred-height; vertical-alignment: top; text: root.review-notice;
                                    color: MobileTheme.warning; font-size: 14px; wrap: word-wrap; }
                            }
                            Text {
                                text: "Выбрано " + root.review-selected + " / " + root.review-total +
                                    (root.review-hidden-selected > 0 ? " · Скрыто: " + root.review-hidden-selected : "");
                                color: MobileTheme.ink; font-size: 14px; wrap: word-wrap;
                            }
                            Timer {
                                interval: 35ms; running: review-list.scroll-pending;
                                triggered => {
                                    review-list.scroll-pending = false;
                                    review-list.content-y = max(min(0px, review-list.height - review-list.content-height), -root.review-scroll-row * 68px);
                                }
                            }
                            review-list := ListView {
                                vertical-stretch: 1; min-height: 70px;
                                horizontal-scrollbar-policy: always-off;
                                mouse-drag-pan-enabled: true;
                                property <int> scroll-revision: root.review-scroll-revision;
                                property <bool> scroll-pending;
                                changed scroll-revision => { self.scroll-pending = true; }
                                for item in root.review-rows : Rectangle {
                                    height: 68px;
                                    background: item.selected ? MobileTheme.selected : MobileTheme.surface;
                                    accessible-role: list-item;
                                    Rectangle { x: 0px; y: 0px; width: 3px; height: parent.height; background: item.suggested ? MobileTheme.review-mark : transparent; }
                                    Rectangle {
                                        x: 8px; y: 0px; width: max(0px, parent.width - 64px); height: parent.height;
                                        Text { x: 2px; y: 2px; width: parent.width - 4px; height: 18px;
                                            text: "#" + item.number + "  ·  " + item.datetime;
                                            color: MobileTheme.ink; font-size: 13px; overflow: elide; }
                                        Text { x: 2px; y: 20px; width: parent.width - 4px; height: 18px;
                                            text: item.coordinates; color: MobileTheme.ink; font-size: 14px; overflow: elide; }
                                        Text { x: 2px; y: 38px; width: parent.width - 4px; height: 28px;
                                            text: item.metrics; color: MobileTheme.label; font-size: 12px; wrap: word-wrap; overflow: elide; }
                                        accessible-role: button; accessible-checkable: true; accessible-checked: item.selected;
                                        accessible-label: "Точка " + item.number;
                                        accessible-action-default => { if (!root.img-busy) { root.review-toggle(item.source-row); } }
                                        RowGesture { enabled: !root.img-busy;
                                            tap(x,y) => { root.review-toggle(item.source-row); }
                                            hold(x,y) => { root.review-toggle(item.source-row); }
                                        }
                                    }
                                    ListIcon { x: parent.width - 52px; y: 15px; width: 38px; height: 38px;
                                        glyph: @image-url("../foxy-slint/ui/icons/scan-eye.svg"); label: "Показать точку на карте";
                                        enabled: !root.img-busy;
                                        clicked => { root.review-locate(item.source-row); }
                                    }
                                    Rectangle { y: parent.height - 1px; width: parent.width; height: 1px; background: MobileTheme.control; }
                                }
                            }
                            review-buttons-scroll := ScrollView {
                                min-width: 0px;
                                height: review-buttons.preferred-width > self.width ? 54px : 40px;
                                content-width: max(self.width, review-buttons.preferred-width);
                                content-height: 40px;
                                horizontal-scrollbar-policy: as-needed;
                                vertical-scrollbar-policy: always-off;
                                review-buttons := HorizontalLayout {
                                    x: 0px; y: 0px;
                                    width: max(review-buttons-scroll.width, self.preferred-width);
                                    height: 40px; spacing: 4px;
                                    ListIcon { width: 36px; height: 36px;
                                        glyph: @image-url("../foxy-slint/ui/icons/scan-eye.svg"); label: "В центр выделенных";
                                        enabled: root.review-selected > 0 && !root.img-busy;
                                        clicked => { root.review-center(); } }
                                    if !root.review-cleanup : Button { text: "Разделить"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-can-split && !root.img-busy; clicked => { root.review-edit(4); } }
                                    if !root.review-cleanup : Button { text: "Сшить"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-can-stitch && !root.img-busy; clicked => { root.review-edit(5); } }
                                    if !root.review-cleanup : Button { text: "Вне сетки"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: !root.img-busy; clicked => { root.review-outside-grid(); } }
                                    Button { text: "Удалить"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-writable && root.review-selected > 0 && !root.img-busy;
                                        clicked => { root.review-edit(2); } }
                                    Button { text: "Удалить с разрывом"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-writable && root.review-selected > 0 && !root.img-busy;
                                        clicked => { root.review-edit(3); } }
                                    Button { text: "Разорвать"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-can-break && !root.img-busy; clicked => { root.review-edit(0); } }
                                    Button { text: "Соединить"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: root.review-can-join && !root.img-busy; clicked => { root.review-edit(1); } }
                                    if root.review-cleanup : Button { text: "Повторить очистку"; min-height: 38px; horizontal-stretch: 0;
                                        enabled: !root.img-busy; clicked => { root.review-repeat(); } }
                                    ListIcon { width: 36px; height: 36px;
                                        glyph: @image-url("../foxy-slint/ui/icons/square-dashed-x.svg");
                                        label: "Снять выделение"; enabled: root.review-selected > 0 && !root.img-busy;
                                        clicked => { root.review-clear(); } }
                                    if root.review-suggested > 0 : Button { text: root.review-only-suggested ? "Все точки" : "Найденные";
                                        enabled: !root.img-busy; min-height: 38px; horizontal-stretch: 0;
                                        clicked => { root.review-filter(!root.review-only-suggested); } }
                                }
                            }
                        }
                    }
                }
                if root.point-dialog == 3 && root.review-map-only : Rectangle {
                    x: 0px; y: 0px; width: parent.width; height: 44px;
                    background: MobileTheme.surface;
                    HorizontalLayout {
                        padding: 4px; spacing: 6px;
                        Text { text: root.review-name; color: MobileTheme.ink; font-size: 14px;
                            overflow: elide; vertical-alignment: center; horizontal-stretch: 1; }
                        Button { text: "К списку"; clicked => { root.review-map-only = false; } }
                        ListIcon { width: 36px; height: 36px; glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                            label: "Закрыть"; clicked => { root.review-close(); } }
                    }
                }
                if root.point-dialog == 3 && root.review-map-only && root.review-marker-visible : Rectangle {
                    x: root.review-marker-x * 1px - 8px; y: root.review-marker-y * 1px - 8px;
                    width: 16px; height: 16px; border-radius: 8px;
                    background: #ff9a0055; border-color: #ffffff; border-width: 2px;
                    Rectangle { x: 7px; y: 3px; width: 2px; height: 10px; background: #ff6500; }
                    Rectangle { x: 3px; y: 7px; width: 10px; height: 2px; background: #ff6500; }
                }
                if root.point-dialog == 1 || root.point-dialog == 2 : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    Rectangle {
                        width: min(parent.width - 16px, 430px);
                        height: min(parent.height - 12px, content.preferred-height + 20px);
                        x: (parent.width - self.width) / 2;
                        y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border; border-width: 1px; border-radius: 6px;
                        clip: true;
                        ScrollView {
                            x: 8px; y: 8px; width: parent.width - 16px; height: parent.height - 16px;
                            horizontal-scrollbar-policy: always-off;
                            content-width: self.width;
                            content-height: max(self.height, content.preferred-height);
                            content := VerticalLayout {
                                width: parent.width; spacing: 7px; padding: 4px;
                                Text { text: root.point-dialog == 1 ? "Проекция WPT" : "Измерение между точками";
                                    color: MobileTheme.ink; font-size: 18px; font-weight: 600; wrap: word-wrap; }
                                if root.point-dialog == 1 : VerticalLayout {
                                    spacing: 7px;
                                    Text { text: root.point-dialog-name; color: MobileTheme.ink; wrap: word-wrap; font-size: 15px; }
                                    Text { text: "Магнитное склонение в центре карты: " + root.point-dialog-declination;
                                        color: MobileTheme.label; wrap: word-wrap; font-size: 14px; }
                                    VerticalLayout {
                                        spacing: 7px;
                                        Text { text: "Магнитный азимут (°)"; color: MobileTheme.label; wrap: word-wrap; font-size: 14px; }
                                        LineEdit { text <=> root.point-dialog-azimuth; min-height: 40px; min-width: 0px;
                                            accessible-label: "Магнитный азимут"; }
                                        Text { text: "Истинный азимут (°)"; color: MobileTheme.label; wrap: word-wrap; font-size: 14px; }
                                        LineEdit { text <=> root.point-dialog-true-azimuth; min-height: 40px; min-width: 0px;
                                            accessible-label: "Истинный азимут"; }
                                        Text { text: "Расстояние (м)"; color: MobileTheme.label; wrap: word-wrap; font-size: 14px; }
                                        LineEdit { text <=> root.point-dialog-distance; min-height: 40px; min-width: 0px;
                                            accessible-label: "Расстояние (м)"; }
                                    }
                                    if root.point-dialog-error != "" : Text { text: root.point-dialog-error; color: MobileTheme.error; wrap: word-wrap; }
                                    HorizontalLayout {
                                        spacing: 6px;
                                        Button { text: "Создать"; min-height: 42px; clicked => {
                                            root.finish-point-dialog(true, root.point-dialog-azimuth, root.point-dialog-distance);
                                        } }
                                        Button { text: "Отмена"; min-height: 42px; clicked => { root.finish-point-dialog(false,"",""); } }
                                    }
                                }
                                if root.point-dialog == 2 : VerticalLayout {
                                    spacing: 7px;
                                    Text { text: "От: " + root.point-measure-from; color: MobileTheme.ink; font-size: 15px; wrap: word-wrap; }
                                    Text { text: "До: " + root.point-measure-to; color: MobileTheme.ink; font-size: 15px; wrap: word-wrap; }
                                    HorizontalLayout {
                                        Text { text: "Расстояние:"; color: MobileTheme.label; font-size: 15px; vertical-alignment: center; }
                                        Text { text: root.point-measure-distance; font-size: 20px; color: MobileTheme.link; horizontal-alignment: right; }
                                    }
                                    HorizontalLayout {
                                        Text { text: "Магн. азимут:"; color: MobileTheme.label; font-size: 15px; vertical-alignment: center; }
                                        Text { text: root.point-measure-bearing; font-size: 20px; color: MobileTheme.bearing; horizontal-alignment: right; }
                                    }
                                    HorizontalLayout {
                                        Text { text: "Ист. азимут:"; color: MobileTheme.label; font-size: 15px; vertical-alignment: center; }
                                        Text { text: root.point-measure-true-bearing; font-size: 20px; color: MobileTheme.success; horizontal-alignment: right; }
                                    }
                                    Button { text: "Закрыть"; min-height: 42px; clicked => { root.finish-point-dialog(false,"",""); } }
                                }
                            }
                        }
                    }
                }
                if root.upload-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000066;
                    TouchArea { }
                    Rectangle {
                        width: max(0px, min(parent.width - 16px, 560px));
                        height: max(0px, min(parent.height - 16px, root.upload-phase == 0 ? 430px : 560px));
                        x: (parent.width - self.width) / 2;
                        y: (parent.height - self.height) / 2;
                        background: MobileTheme.surface; border-color: MobileTheme.panel-border;
                        border-width: 1px; border-radius: 6px; clip: true;
                        VerticalLayout {
                            padding: 10px; spacing: 6px;
                            Text { text: "FoxyUpload · FTP"; color: MobileTheme.ink;
                                font-size: 20px; font-weight: 600; }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            if root.upload-phase == 1 || root.upload-phase == 3 : Text {
                                text: root.upload-status; color: MobileTheme.ink; wrap: word-wrap; font-size: 14px;
                            }
                            if root.upload-phase == 3 : Rectangle {
                                height: 8px; border-radius: 4px; background: MobileTheme.control;
                                Rectangle { x: 0px; y: 0px; height: parent.height;
                                    width: parent.width * root.upload-percent / 100;
                                    background: MobileTheme.link; border-radius: 4px; }
                            }
                            if root.upload-error != "" : Text { text: root.upload-error;
                                color: MobileTheme.error; wrap: word-wrap; font-size: 14px; }
                            upload-scroll := ScrollView {
                                vertical-stretch: 1;
                                min-width: 0px;
                                horizontal-scrollbar-policy: always-off;
                                // Use the actual visible canvas, not the outer
                                // width minus a guessed scrollbar thickness.
                                content-width: self.visible-width;
                                content-height: max(self.visible-height, upload-content.preferred-height);
                                // The log is vertical-only, including touch drags.
                                changed content-x => { if (self.content-x != 0px) { self.content-x = 0px; } }
                                upload-content := VerticalLayout {
                                    x: 0px; y: 0px; width: upload-scroll.content-width;
                                    padding-left: 8px; padding-right: 12px;
                                    padding-top: 4px; padding-bottom: 4px; spacing: 7px;
                                    if root.upload-phase == 0 : VerticalLayout {
                                        spacing: 4px;
                                        Text { text: "Папка на FTP-сервере"; color: MobileTheme.label; font-size: 14px; }
                                        LineEdit { text <=> root.upload-folder; min-height: 40px;
                                            accessible-label: "Папка на FTP-сервере"; }
                                        if root.upload-has-points : Text {
                                            text: "WPT: " + root.upload-wpt; color: MobileTheme.label; font-size: 14px;
                                            wrap: word-wrap;
                                        }
                                        if root.upload-has-points : Text {
                                            text: "WPT — новый файл с сегодняшней датой. WPT+ — дополнить существующий WPT.";
                                            color: MobileTheme.label; font-size: 14px; wrap: word-wrap;
                                        }
                                        Text { text: "Файлы сохраняются в 10-Tracks. Совпадающие имена PLT получают суффикс. WPT перезаписывается только после подтверждения или выбора WPT+.";
                                            color: MobileTheme.label; wrap: word-wrap; font-size: 13px; }
                                    }
                                    if root.upload-phase == 4 : Text { text: root.upload-status;
                                        color: MobileTheme.ink; min-width: 0px; wrap: word-wrap; font-size: 14px; }
                                    Text { text: root.upload-summary; color: MobileTheme.ink; min-width: 0px;
                                        wrap: word-wrap; font-size: 14px; }
                                    if root.upload-log != "" : Text { text: root.upload-log;
                                        color: MobileTheme.label; min-width: 0px; wrap: word-wrap; font-size: 12px; }
                                }
                            }
                            if root.upload-phase == 2 || (root.upload-phase == 4 && root.upload-remaining) : Text {
                                text: "FTP не шифруется. Перед отправкой PLT/WPT одноимённый файл на сервере удаляется. Существующая сетка GPX не заменяется.";
                                color: MobileTheme.warning; wrap: word-wrap; font-size: 13px;
                            }
                            if root.upload-phase == 0 : HorizontalLayout {
                                spacing: 6px;
                                if !root.upload-has-points : Button { text: "Подготовить"; min-height: 42px;
                                    clicked => { root.prepare-upload(root.upload-folder, false); } }
                                if root.upload-has-points : Button { text: "WPT"; min-height: 42px;
                                    clicked => { root.prepare-upload(root.upload-folder, false); } }
                                if root.upload-has-points : Button { text: "WPT+"; min-height: 42px;
                                    clicked => { root.prepare-upload(root.upload-folder, true); } }
                                Button { text: "Отмена"; min-height: 42px; clicked => { root.close-upload(); } }
                            }
                            if root.upload-phase == 1 : Text {
                                text: "Пожалуйста, подождите…"; color: MobileTheme.label; font-size: 14px;
                            }
                            if root.upload-phase == 2 : HorizontalLayout {
                                spacing: 6px;
                                Button { text: "Отправить на FTP"; min-height: 42px; clicked => { root.send-upload(); } }
                                Button { text: "Закрыть"; min-height: 42px; clicked => { root.close-upload(); } }
                            }
                            if root.upload-phase == 3 : Button {
                                text: root.upload-cancelling ? "Отмена передачи…" : "Отменить передачу";
                                enabled: !root.upload-cancelling; min-height: 42px;
                                clicked => { root.cancel-upload(); }
                            }
                            if root.upload-phase == 4 : HorizontalLayout {
                                spacing: 6px;
                                if root.upload-remaining : Button {
                                    text: "Повторить"; min-height: 42px; clicked => { root.send-upload(); }
                                }
                                Button { text: "Закрыть"; min-height: 42px; clicked => { root.close-upload(); } }
                            }
                        }
                    }
                }
                if root.prop-open : MobilePropertyForm {
                    width: parent.width; height: parent.height;
                    data: root.prop-data; track-colors: root.prop-track-colors;
                    point-colors: root.prop-point-colors; more-colors: root.prop-more-colors;
                    text-colors: root.prop-text-colors; categories: root.prop-categories;
                    busy: root.img-busy; notice: root.prop-notice;
                    edit(field,value) => { root.edit-property(field,value); }
                    finish(apply) => { root.finish-properties(apply); }
                    save(format) => { root.save-properties(format); }
                    select-source => { root.select-property-source(); }
                }
                if root.error-notice != "" && !root.img-busy : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #00000077;
                    TouchArea { }
                    Rectangle {
                        width: min(parent.width - 24px, 480px);
                        height: min(parent.height - 24px, 300px);
                        x: (parent.width - self.width) / 2;
                        y: (parent.height - self.height) / 2;
                        border-radius: 8px; background: MobileTheme.page;
                        VerticalLayout {
                            padding: 12px; spacing: 10px;
                            Text { text: "Сообщение FoxyXplorer"; font-size: 19px; font-weight: 600; color: MobileTheme.ink; }
                            Rectangle { height: 1px; background: MobileTheme.separator; }
                            error-scroll := ScrollView {
                                vertical-stretch: 1; min-width: 0px;
                                horizontal-scrollbar-policy: always-off;
                                content-width: self.visible-width;
                                content-height: max(self.visible-height, error-text.preferred-height + 8px);
                                changed content-x => { if (self.content-x != 0px) { self.content-x = 0px; } }
                                error-text := Text {
                                    x: 4px; y: 4px; width: max(0px, error-scroll.content-width - 12px);
                                    text: root.error-notice; color: MobileTheme.ink; wrap: word-wrap;
                                }
                            }
                            Button { text: "Закрыть"; min-height: 40px;
                                clicked => { root.error-notice = ""; }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn current_viewport(ui: &AndroidWindow) -> Option<Viewport> {
    Viewport::new(
        f64::from(ui.get_viewport_width()),
        f64::from(ui.get_viewport_height()),
        f64::from(ui.window().scale_factor()),
    )
}

#[derive(Clone, Copy)]
struct PinchSample {
    viewport: Viewport,
    center: (f64, f64),
    scale: f64,
}
impl PinchSample {
    fn new(ui: &AndroidWindow, x: f32, y: f32, scale: f32) -> Option<Self> {
        if !x.is_finite() || !y.is_finite() || !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        Some(Self {
            viewport: current_viewport(ui)?,
            center: (f64::from(x), f64::from(y)),
            scale: f64::from(scale),
        })
    }
}

#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    let files = app
        .internal_data_path()
        .expect("Android private files directory");
    slint::android::init(app.clone()).expect("initialize Slint Android backend");
    let ui = AndroidWindow::new().expect("create Android window");
    let initial = Camera::from_lat_lon(START_LAT, START_LON, START_ZOOM).unwrap();
    let camera = Rc::new(Cell::new(initial));
    let state = Rc::new(RefCell::new(
        Mobile::new(&ui, files, camera.clone()).expect("initialize mobile map"),
    ));
    state.borrow_mut().refresh_theme(&ui, &app);
    let pinch = Rc::new(Cell::new(None::<PinchSample>));
    let gestures = Rc::new(RefCell::new(MapGestureGate::default()));
    let contacts = gestures.clone();
    ui.on_map_contact(move || contacts.borrow_mut().contact(Instant::now()));
    let pick_cancel = gestures.clone();
    ui.on_cancel_map_pick(move || pick_cancel.borrow_mut().cancel_pick());
    let pan_camera = camera.clone();
    let pan_pinch = pinch.clone();
    let pan_ui = ui.as_weak();
    ui.on_pan_by(move |dx, dy| {
        if pan_pinch.get().is_some()
            || pan_ui
                .upgrade()
                .is_none_or(|ui| ui.get_img_busy() || ui.get_settings_open() || ui.get_drop_open() || ui.get_sync_open())
        {
            return;
        }
        let mut c = pan_camera.get();
        c.pan_by(f64::from(dx), f64::from(dy));
        pan_camera.set(c);
    });
    let start_pinch = pinch.clone();
    let start_ui = ui.as_weak();
    let start_gestures = gestures.clone();
    let start_state = state.clone();
    ui.on_pinch_start(move |x, y, s| {
        // A release can be delivered before the scale recognizer starts.
        // Discard those provisional edits and roll back any grabbed handle,
        // including a drag whose release has not yet been confirmed.
        start_gestures.borrow_mut().start(Instant::now());
        if let Some(ui) = start_ui.upgrade() {
            if let Ok(mut mobile) = start_state.try_borrow_mut() { mobile.geometry_abort(&ui); }
        }
        start_pinch.set(
            start_ui
                .upgrade()
                .and_then(|ui| PinchSample::new(&ui, x, y, s)),
        );
    });
    let move_pinch = pinch.clone();
    let move_camera = camera.clone();
    let move_ui = ui.as_weak();
    ui.on_pinch_move(move |x, y, s| {
        let Some(ui) = move_ui.upgrade() else {
            return;
        };
        if ui.get_img_busy() || ui.get_settings_open() || ui.get_drop_open() || ui.get_sync_open() {
            move_pinch.set(None);
            return;
        }
        let Some(next) = PinchSample::new(&ui, x, y, s) else {
            move_pinch.set(None);
            return;
        };
        let Some(prev) = move_pinch.replace(Some(next)) else {
            return;
        };
        if prev.viewport != next.viewport {
            return;
        }
        let mut c = move_camera.get();
        let zoom = (c.zoom + (next.scale / prev.scale).log2())
            .clamp(0.0, foxy_core::map::xyz::MAX_CAMERA_ZOOM);
        c.zoom_to_between(next.viewport, prev.center, next.center, zoom);
        move_camera.set(c);
    });
    let end_pinch = pinch.clone();
    let end_gestures = gestures.clone();
    ui.on_pinch_end(move |_| {
        end_pinch.set(None);
        end_gestures.borrow_mut().end(Instant::now());
    });

    let edit_state = state.clone();
    let edit_ui = ui.as_weak();
    let press_gestures = gestures.clone();
    ui.on_geometry_press(move |x,y| {
        // Keep the previous edit transaction reversible during arbitration.
        if !press_gestures.borrow().can_press_edit(Instant::now()) { return false; }
        let Some(ui)=edit_ui.upgrade() else {return false;};
        let Some(v)=current_viewport(&ui) else {return false;};
        if let Ok(mut mobile)=edit_state.try_borrow_mut() {
            mobile.geometry_press(&ui,v,(f64::from(x),f64::from(y)))
        } else {false}
    });
    let edit_state=state.clone();
    let edit_ui=ui.as_weak();
    ui.on_geometry_move(move |x,y| {
        let Some(ui)=edit_ui.upgrade() else {return;};
        let Some(v)=current_viewport(&ui) else {return;};
        if let Ok(mut mobile)=edit_state.try_borrow_mut(){mobile.geometry_move(&ui,v,(f64::from(x),f64::from(y)));}
    });
    let edit_state=state.clone();
    let edit_ui=ui.as_weak();
    let release_gestures = gestures.clone();
    let release_camera = camera.clone();
    ui.on_geometry_release(move |x,y,cancel| {
        let Some(ui)=edit_ui.upgrade() else {return;};
        let now = Instant::now();
        if !cancel {
            if let Some(v) = current_viewport(&ui) {
                if release_gestures.borrow_mut().defer(now, MapEdit::Release {
                    viewport: v, camera: release_camera.get(), point: (f64::from(x),f64::from(y)),
                }) { return; }
            }
        }
        if let Ok(mut mobile)=edit_state.try_borrow_mut(){mobile.geometry_abort(&ui);}
    });
    let edit_state=state.clone();
    let edit_ui=ui.as_weak();
    ui.on_geometry_abort(move || {
        let Some(ui)=edit_ui.upgrade() else {return;};
        if let Ok(mut mobile)=edit_state.try_borrow_mut(){mobile.geometry_abort(&ui);}
    });
    let action = Rc::new(RefCell::new(VecDeque::<Action>::new()));
    let a=action.clone();
    ui.on_edit_geometry(move || a.borrow_mut().push_back(Action::EditGeometry));
    let a=action.clone();
    ui.on_undo_geometry(move || a.borrow_mut().push_back(Action::UndoGeometry));
    let a=action.clone();
    ui.on_delete_geometry_vertex(move || a.borrow_mut().push_back(Action::DeleteGeometryVertex));
    let a=action.clone();
    ui.on_finish_geometry(move || a.borrow_mut().push_back(Action::FinishGeometry));
    let a=action.clone();
    ui.on_cancel_geometry(move || a.borrow_mut().push_back(Action::CancelGeometry));
    let a = action.clone();
    ui.on_choose_draw_tool(move |tool| a.borrow_mut().push_back(Action::ChooseDrawTool(tool)));
    let draw_gestures = gestures.clone();
    let draw_camera = camera.clone();
    let draw_ui = ui.as_weak();
    ui.on_draw_tap(move |x, y, tool| {
        let Some(ui) = draw_ui.upgrade() else { return; };
        let Some(v) = current_viewport(&ui) else { return; };
        if let Some(point) = mobile_drawing::coordinates(v, draw_camera.get(), (f64::from(x), f64::from(y))) {
            draw_gestures.borrow_mut().defer(Instant::now(), MapEdit::Tap(tool, point));
        }
    });
    let a = action.clone();
    ui.on_undo_draw(move || a.borrow_mut().push_back(Action::UndoDraw));
    let a = action.clone();
    ui.on_finish_draw(move || a.borrow_mut().push_back(Action::FinishDraw));
    let a = action.clone();
    ui.on_cancel_draw(move || a.borrow_mut().push_back(Action::CancelDraw));
    let a = action.clone();
    ui.on_choose_root(move || a.borrow_mut().push_back(Action::ChooseRoot));
    let a = action.clone();
    ui.on_drop_show(move || a.borrow_mut().push_back(Action::DropOpen));
    let a = action.clone();
    ui.on_sync_show(move || a.borrow_mut().push_back(Action::SyncOpen));
    let a = action.clone();
    ui.on_sync_start(move || a.borrow_mut().push_back(Action::SyncStart));
    let a = action.clone();
    ui.on_sync_stop(move || a.borrow_mut().push_back(Action::SyncStop));
    let a = action.clone();
    ui.on_sync_refresh(move || a.borrow_mut().push_back(Action::SyncRefresh));
    let a = action.clone();
    ui.on_sync_confirm(move |code| a.borrow_mut().push_back(Action::SyncConfirm(code.to_string())));
    let a = action.clone();
    ui.on_sync_forget(move || a.borrow_mut().push_back(Action::SyncForget));
    let a = action.clone();
    ui.on_drop_start(move || a.borrow_mut().push_back(Action::DropStart));
    let a = action.clone();
    ui.on_drop_stop(move || a.borrow_mut().push_back(Action::DropStop));
    let a = action.clone();
    ui.on_drop_refresh(move || a.borrow_mut().push_back(Action::DropRefresh));
    let a = action.clone();
    ui.on_drop_select(move |i| a.borrow_mut().push_back(Action::DropIp(i)));
    let a = action.clone();
    ui.on_clear_img(move || a.borrow_mut().push_back(Action::ClearImg));
    let a = action.clone();
    ui.on_choose_img(move || a.borrow_mut().push_back(Action::ChooseImg));
    let a = action.clone();
    ui.on_choose_kit(move || a.borrow_mut().push_back(Action::ChooseKit));
    let a = action.clone();
    ui.on_choose_remote(move || a.borrow_mut().push_back(Action::ChooseRemote));
    let a = action.clone();
    ui.on_edit_ftp(move || a.borrow_mut().push_back(Action::EditFtp));
    let a = action.clone();
    ui.on_edit_wikimapia(move || a.borrow_mut().push_back(Action::EditWikimapia));
    let a = action.clone();
    ui.on_wm_close(move || a.borrow_mut().push_back(Action::WikimapiaClose));
    let a = action.clone();
    ui.on_wm_open(move || a.borrow_mut().push_back(Action::WikimapiaOpen));
    let search_gestures = gestures.clone();
    ui.on_search_map_dismiss(move || {
        search_gestures.borrow_mut().defer(Instant::now(), MapEdit::SearchDismiss);
    });
    let a = action.clone();
    ui.on_search_navigate(move |revision, row, member, fit| {
        let Ok(revision) = revision.as_str().parse::<u64>() else { return; };
        let Ok(row) = usize::try_from(row) else { return; };
        let member = if member.is_empty() { None } else {
            let Ok(member) = member.as_str().parse::<usize>() else { return; };
            Some(member)
        };
        a.borrow_mut().push_back(Action::SearchNavigate(revision, row, member, fit));
    });
    let wm_gestures = gestures.clone();
    let wm_camera = camera.clone();
    let wm_ui = ui.as_weak();
    ui.on_map_pick_tap(move |x, y| {
        let Some(ui) = wm_ui.upgrade() else { return; };
        let Some(viewport) = current_viewport(&ui) else { return; };
        wm_gestures.borrow_mut().defer(Instant::now(), MapEdit::Pick {
            viewport, camera: wm_camera.get(), point: (f64::from(x), f64::from(y)),
        });
    });
    let a = action.clone();
    ui.on_map_pick_row(move |token,row,long,x,y| a.borrow_mut().push_back(Action::MapPickRow(token,row,long,x,y)));
    let a = action.clone();
    ui.on_map_reference_action(move |command| a.borrow_mut().push_back(Action::MapReference(command)));
    let a = action.clone();
    ui.on_cancel_download(move || a.borrow_mut().push_back(Action::CancelDownload));
    let a = action.clone();
    ui.on_choose_geodata(move || a.borrow_mut().push_back(Action::ChooseGeodata));
    let a = action.clone();
    ui.on_open_session(move || a.borrow_mut().push_back(Action::OpenSession));
    let a = action.clone();
    ui.on_save_session(move || a.borrow_mut().push_back(Action::SaveSession));
    let a = action.clone();
    ui.on_clear_session(move || a.borrow_mut().push_back(Action::ClearSession));
    let a = action.clone();
    ui.on_select_map(move |i| a.borrow_mut().push_back(Action::SelectMap(i)));
    let a = action.clone();
    ui.on_dismiss_message(move || a.borrow_mut().push_back(Action::Dismiss));
    let a = action.clone();
    ui.on_fit_map(move || a.borrow_mut().push_back(Action::Fit));
    let a = action.clone();
    ui.on_cycle_track_display(move || a.borrow_mut().push_back(Action::CycleTrackDisplay));
    let a = action.clone();
    ui.on_select_all_or_clear(move |all| a.borrow_mut().push_back(Action::SelectAllOrClear(all)));
    let a = action.clone();
    ui.on_delete_selected(move || a.borrow_mut().push_back(Action::DeleteSelected));
    let a = action.clone();
    ui.on_history_action(move |redo| a.borrow_mut().push_back(Action::History(redo)));
    let a = action.clone();
    ui.on_list_query(move |tracks, query| {
        a.borrow_mut()
            .push_back(Action::List(ListAction::Query(tracks, query.to_string())))
    });
    let a = action.clone();
    ui.on_list_group(move |tracks, mode| {
        a.borrow_mut()
            .push_back(Action::List(ListAction::Group(tracks, mode)))
    });
    let a = action.clone();
    ui.on_list_row(move |tracks, key, eye| {
        a.borrow_mut()
            .push_back(Action::List(ListAction::Row(tracks, key.to_string(), eye)))
    });

    let a = action.clone();
    ui.on_list_gesture(move |tracks, key, long, x, y| {
        a.borrow_mut().push_back(Action::List(ListAction::Gesture(tracks, key.to_string(), long, x, y)))
    });
    let a = action.clone();
    ui.on_open_upload(move || a.borrow_mut().push_back(Action::OpenUpload));
    let a = action.clone();
    ui.on_prepare_upload(move |folder, append| a.borrow_mut().push_back(Action::PrepareUpload(folder.to_string(), append)));
    let a = action.clone();
    ui.on_send_upload(move || a.borrow_mut().push_back(Action::SendUpload));
    let a = action.clone();
    ui.on_cancel_upload(move || a.borrow_mut().push_back(Action::CancelUpload));
    let a = action.clone();
    ui.on_close_upload(move || a.borrow_mut().push_back(Action::CloseUpload));
    let a = action.clone();
    ui.on_export_objects(move |format, save| {
        a.borrow_mut().push_back(Action::Export(format.to_string(), save))
    });

    let a = action.clone();
    ui.on_open_properties(move || a.borrow_mut().push_back(Action::OpenProperties));
    let a = action.clone();
    ui.on_center_context(move || a.borrow_mut().push_back(Action::CenterContext));
    let a = action.clone();
    ui.on_delete_context(move || a.borrow_mut().push_back(Action::DeleteContext));
    let a = action.clone();
    ui.on_copy_track(move || a.borrow_mut().push_back(Action::CopyTrack));
    let a = action.clone();
    ui.on_set_simplify_tolerance(move |value| a.borrow_mut().push_back(Action::SetSimplifyTolerance(value)));
    let a = action.clone();
    ui.on_set_theme(move |mode| a.borrow_mut().push_back(Action::SetTheme(mode)));
    let a = action.clone();
    ui.on_open_licenses(move || a.borrow_mut().push_back(Action::OpenLicenses));
    let a = action.clone();
    ui.on_licenses_back(move || a.borrow_mut().push_back(Action::LicensesBack));
    let a = action.clone();
    ui.on_check_update(move || a.borrow_mut().push_back(Action::CheckUpdate));
    let a = action.clone();
    ui.on_open_link(move |url| {
        // Only the three fixed targets the UI offers are accepted.
        let target = match url.as_str() {
            "https://github.com/grantbor/FoxyXplorer" => foxy_services::update_check::PROJECT_URL,
            "https://github.com/grantbor/FoxyXplorer/blob/main/docs/user-guide.md" => foxy_services::update_check::MANUAL_URL,
            "https://github.com/grantbor/FoxyXplorer/releases/latest" => foxy_services::update_check::LATEST_URL,
            _ => return,
        };
        a.borrow_mut().push_back(Action::OpenLink(target));
    });
    let a = action.clone();
    ui.on_simplify_tracks(move || a.borrow_mut().push_back(Action::SimplifyTracks));
    let a = action.clone();
    ui.on_cleanup_track(move || a.borrow_mut().push_back(Action::CleanupTrack));
    let a = action.clone();
    ui.on_open_track_list(move || a.borrow_mut().push_back(Action::OpenTrackList));
    let a = action.clone();
    ui.on_merge_tracks(move || a.borrow_mut().push_back(Action::MergeTracks));
    let a = action.clone();
    ui.on_split_segments(move || a.borrow_mut().push_back(Action::SplitSegments));
    let a = action.clone();
    ui.on_convert_area(move || a.borrow_mut().push_back(Action::ConvertArea));
    let a = action.clone();
    ui.on_review_outside_grid(move || a.borrow_mut().push_back(Action::ReviewOutsideGrid));
    let a = action.clone();
    ui.on_review_center(move || a.borrow_mut().push_back(Action::ReviewCenter));
    let a = action.clone();
    ui.on_review_toggle(move |row| a.borrow_mut().push_back(Action::ReviewToggle(row)));
    let a = action.clone();
    ui.on_review_filter(move |only| a.borrow_mut().push_back(Action::ReviewFilter(only)));
    let a = action.clone();
    ui.on_review_clear(move || a.borrow_mut().push_back(Action::ReviewClear));
    let a = action.clone();
    ui.on_review_locate(move |row| a.borrow_mut().push_back(Action::ReviewLocate(row)));
    let a = action.clone();
    ui.on_review_edit(move |code| a.borrow_mut().push_back(Action::ReviewEdit(code)));
    let a = action.clone();
    ui.on_review_repeat(move || a.borrow_mut().push_back(Action::ReviewRepeat));
    let a = action.clone();
    ui.on_review_close(move || a.borrow_mut().push_back(Action::ReviewClose));
    let a = action.clone();
    ui.on_copy_coordinates(move |format| a.borrow_mut().push_back(Action::CopyCoordinates(format)));
    let a = action.clone();
    ui.on_open_projection(move || a.borrow_mut().push_back(Action::OpenProjection));
    let a = action.clone();
    ui.on_measure_points(move || a.borrow_mut().push_back(Action::MeasurePoints));
    let a = action.clone();
    ui.on_finish_point_dialog(move |apply, azimuth, distance| a.borrow_mut().push_back(
        Action::FinishPointDialog(apply, azimuth.to_string(), distance.to_string())));
    let a = action.clone();
    ui.on_edit_projection_mag(move |value| a.borrow_mut().push_back(
        Action::EditProjectionMag(value.to_string())));
    let a = action.clone();
    ui.on_edit_projection_true(move |value| a.borrow_mut().push_back(
        Action::EditProjectionTrue(value.to_string())));
    let a = action.clone();
    ui.on_edit_property(move |field, value| a.borrow_mut().push_back(Action::EditProperty(field, value.to_string())));
    let a = action.clone();
    ui.on_finish_properties(move |apply| a.borrow_mut().push_back(Action::FinishProperties(apply)));
    let a = action.clone();
    ui.on_save_properties(move |format| a.borrow_mut().push_back(Action::SaveProperties(format.to_string())));
    let a = action.clone();
    ui.on_select_property_source(move || a.borrow_mut().push_back(Action::SelectPropertySource));

    let timer = Timer::default();
    let weak = ui.as_weak();
    let mobile = state.clone();
    let activity = app.clone();
    let notice_clock = RefCell::new((slint::SharedString::default(), None::<Instant>));
    let mut map_scale = map_scale::ScaleDisplay::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(v) = current_viewport(&ui) else {
            return;
        };
        let mut mobile = mobile.borrow_mut();
        // Map releases are provisional until the scale recognizer has had
        // time to claim them. Preserve distinct taps in geographic coordinates,
        // even at high zoom or if an ordinary pan follows. Flush before a
        // toolbar command (e.g. Undo/Finish) to maintain user event ordering.
        let pending: Vec<_> = action.borrow_mut().drain(..).collect();
        let edits = gestures.borrow_mut().take_ready(Instant::now(), !pending.is_empty());
        for edit in edits {
            match edit {
                MapEdit::SearchDismiss => mobile.dismiss_search(&ui),
                MapEdit::Tap(tool, point) => mobile.action(&ui, &activity, Action::DrawTap(tool, point)),
                MapEdit::Pick {viewport, camera: original_camera, point} => {
                    if viewport == v && original_camera == camera.get() {
                        mobile.map_tap(&ui, v, original_camera, point);
                    }
                }
                MapEdit::Release {viewport, camera: original_camera, point} => {
                    if viewport == v && original_camera == camera.get() && ui.get_active_tool() == 4 && !ui.get_img_busy() {
                        mobile.geometry_release(&ui, v, point, false);
                    } else { mobile.geometry_abort(&ui); }
                }
            }
        }
        for action in pending {
            if !matches!(&action, Action::DrawTap(..)) { pinch.set(None); }
            mobile.action(&ui, &activity, action);
        }
        mobile.tick(&ui, &activity, v);
        mobile.sync_projection_dialog(&ui);
        map_scale.update(&ui, v, camera.get(), false);
        let notice = ui.get_operation_status();
        let mut clock = notice_clock.borrow_mut();
        let (previous_notice, notice_since) = &mut *clock;
        if *previous_notice != notice {
            let line = notice.as_str().split_whitespace().collect::<Vec<_>>().join(" ");
            ui.set_operation_line(line.into());
            *previous_notice = notice.clone();
            *notice_since = None;
        }
        if notice.is_empty() || ui.get_img_busy() || ui.get_download_active() {
            *notice_since = None;
        } else if notice_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3) {
            ui.set_operation_status("".into());
            ui.set_operation_line("".into());
            *previous_notice = "".into();
            *notice_since = None;
        }
    });
    ui.run().expect("run mobile map");
    drop(timer);
    state.borrow_mut().shutdown(&ui, &app);
}
