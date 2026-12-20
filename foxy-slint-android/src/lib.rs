//! A5.9: named mobile sessions, autosave and session reset. Shared raster and grid adapters are
//! the same as the desktop; Android provides document access and the shell.
#![cfg(target_os = "android")]

#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_ozf.rs"]
mod desktop_ozf;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_tiles.rs"]
mod desktop_tiles;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_view.rs"]
mod desktop_view;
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
mod geodata;
mod img_view;
mod kit;
mod mobile;
mod mobile_lists;
mod session;
mod settings;
use map::{Camera, Viewport};
use mobile::{Action, Mobile};
use mobile_lists::ListAction;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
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
    import { Button, ScrollView, ListView, LineEdit } from "std-widgets.slint";

    export struct TileView {
        left: float, top: float, tile-width: float, tile-height: float, picture: image,
    }
    export struct GridLabel {
        left: float, top: float, label-width: float, label-height: float, text: string,
    }
    export struct WikiLabel {
        anchor-x: float, anchor-y: float, name: string,
    }

    export struct GeoLabel {
        anchor-x: float, anchor-y: float, name: string, background: color, foreground: color,
    }

    export struct GeoListRow {
        key: string, name: string, detail: string, metric: string,
        marker: color, shown: bool, partial: bool, folder: bool, expanded: bool,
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
        border-color: root.active ? #91b9ff : #59616a;
        background: !root.enabled ? #35393f : root.active ? #315587 : touch.pressed ? #737d89 : #454b53;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: 21px; height: 21px; source: root.glyph;
            colorize: root.enabled ? #ffffff : #9ca2aa;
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
        out property <length> caption-width: min(root.expanded ? (root.width < 300px ? 92px : 120px) :
            max(0px, root.width - 4px), max(52px, count-text.preferred-width + 34px));
        height: 42px;
        background: title-touch.pressed || root.expanded ? #535b65 : #41464f;
        border-color: #59616a; border-width: 1px;
        accessible-role: button;
        accessible-label: root.label + " (" + root.count + ")";
        accessible-checkable: true;
        accessible-checked: root.expanded;
        accessible-action-default => { root.toggle(); }
        Image {
            x: 8px; y: (parent.height - 20px) / 2; width: 20px; height: 20px;
            source: root.glyph; colorize: root.expanded ? #b5d3ff : #ffffff;
        }
        count-text := Text {
            x: 31px; width: max(0px, root.caption-width - 31px); height: parent.height;
            text: "(" + root.count + ")";
            font-size: root.expanded && root.width < 300px && root.count > 999 ? 12px : 15px;
            color: white;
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
        border-color: root.active ? #91b9ff : #59616a;
        background: !root.enabled ? #35393f : root.active ? #315587 : touch.pressed ? #737d89 : #454b53;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: 20px; height: 20px; source: root.glyph;
            colorize: root.enabled ? #ffffff : #9ca2aa;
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
        property <length> row-height: root.tracks ? 48px : 60px;
        property <length> group-side: root.width < 300px ? 28px : 34px;
        height: 42px + (root.expanded ? root.body-height : 0px);
        background: #282b30;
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
            for item in root.items : Rectangle {
                height: root.row-height;
                background: item.folder ? #383e45 : #282b30;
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
                        colorize: white;
                    }
                    Text {
                        x: 23px; width: parent.width - 23px; height: parent.height;
                        text: item.name; font-size: 15px; font-weight: 600; color: white;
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
                        border-width: 1px; border-color: #777777;
                        border-radius: root.tracks ? 2px : 6px;
                        background: item.marker;
                        opacity: item.shown ? 1 : 0.45;
                    }
                    Text {
                        x: 18px; y: 3px; width: max(0px,parent.width - 18px); height: 24px;
                        text: item.name; font-size: 15px;
                        color: item.shown ? #ffffff : #b4b8bf;
                        vertical-alignment: center; overflow: elide;
                    }
                    Text {
                        x: 18px; y: 25px; width: max(0px,parent.width - 18px); height: 17px;
                        text: item.detail; font-size: 12px; color: #bfc6ce; overflow: elide;
                    }
                    if !root.tracks : Text {
                        x: 18px; y: 41px; width: max(0px,parent.width - 18px); height: 17px;
                        text: item.metric; font-size: 12px; color: #bfc6ce; overflow: elide;
                    }
                }
                Rectangle { x: 4px; y: parent.height - 1px; width: parent.width - 12px; height: 1px; background: #3b4148; }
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
                border-radius: 3px; background: #41474f;
            }
            Rectangle {
                x: 2px; width: 6px; height: parent.thumb-size;
                y: parent.limit > 0px ? (parent.height - self.height) *
                    (max(0px,min(-rows.content-y,parent.limit)) / parent.limit) : 0px;
                border-radius: 3px; background: #a4afbd;
            }
        }
        if root.expanded && root.items.length == 0 : Text {
            x: 8px; y: 42px; width: root.width - 16px; height: root.body-height;
            text: root.query != "" ? "Ничего не найдено" : root.tracks ? "Нет треков" : "Нет точек";
            font-size: 13px; color: #bfc6ce; vertical-alignment: center; horizontal-alignment: center;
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
                background: root.active-index == index ? #4955b8 : row-touch.pressed ? #454b53 : #282b30;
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
                    colorize: white;
                }
                Text {
                    x: 44px; y: 0px; width: max(0px,parent.width - 50px); height: parent.height;
                    text: item.name; font-size: 15px; color: white; vertical-alignment: center; overflow: elide;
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
                x: 2px; width: 6px; height: parent.height; border-radius: 3px; background: #41474f;
            }
            Rectangle {
                x: 2px; width: 6px; height: parent.thumb-size;
                y: parent.limit > 0px ? (parent.height - self.height) *
                    (max(0px,min(-rows.content-y,parent.limit)) / parent.limit) : 0px;
                border-radius: 3px; background: #a4afbd;
            }
        }
    }

    component ToolbarButton inherits Rectangle {
        in property <image> glyph;
        in property <string> label;
        in property <bool> enabled: true;
        callback clicked();
        width: 36px; height: 36px;
        border-radius: 5px;
        border-width: 1px;
        border-color: #454b53;
        background: !root.enabled ? #2b2e33 : touch.pressed ? #515b68 : #343940;
        accessible-role: button;
        accessible-label: root.label;
        accessible-enabled: root.enabled;
        accessible-action-default => { if (root.enabled) { root.clicked(); } }
        Image {
            x: (parent.width - self.width) / 2; y: (parent.height - self.height) / 2;
            width: 20px; height: 20px;
            source: root.glyph; colorize: root.enabled ? #ffffff : #777e88;
        }
        touch := TouchArea {
            enabled: root.enabled;
            clicked => { root.clicked(); }
        }
    }

    export component AndroidWindow inherits Window {
        title: "FoxyXplorer - Android A5.9";
        in property <bool> img-active;
        in property <bool> img-busy;
        in property <bool> img-osm;
        in property <string> img-name;
        in property <string> img-status;
        in property <string> img-problem;
        in property <bool> local-active;
        in property <TileView> img-tile;
        in property <[TileView]> tiles;
        in property <bool> kit-available;
        in property <[TileView]> geo-tiles;
        in property <[TileView]> geo-markers;
        in property <[GeoLabel]> geo-labels;
        in property <[GeoListRow]> track-rows;
        in property <[GeoListRow]> point-rows;
        in property <int> track-count;
        in property <int> point-count;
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
        in property <[MapChoice]> map-rows;
        in-out property <int> map-index;
        in property <string> operation-status;
        in property <bool> xyz-active: true;
        in property <string> online-credit;
        in-out property <bool> settings-open;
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
        callback pinch-start(float,float,float);
        callback pinch-move(float,float,float);
        callback pinch-end(bool);
        callback choose-root();
        callback choose-img();
        callback clear-img();
        callback choose-kit();
        callback choose-geodata();
        callback open-session();
        callback save-session();
        callback clear-session();
        callback list-query(bool,string);
        callback list-group(bool,int);
        callback list-row(bool,string,bool);
        callback select-map(int);
        callback dismiss-message();
        callback fit-map();

        VerticalLayout {
            padding-top: root.safe-area-insets.top;
            padding-bottom: root.safe-area-insets.bottom;
            padding-left: root.safe-area-insets.left;
            padding-right: root.safe-area-insets.right;
            spacing: 0px;

            // Fixed, icon-only mobile toolbar. It occupies 40 logical px,
            // outside the map viewport, so projection and hit testing agree.
            Rectangle {
                height: root.settings-open ? 0px : 40px;
                vertical-stretch: 0;
                visible: !root.settings-open;
                clip: true;
                background: #282b30;
                ToolbarButton {
                    x: 2px; y: 2px; enabled: !root.img-busy;
                    label: "Комплект"; glyph: @image-url("../foxy-slint/ui/icons/folder-open.svg");
                    clicked => { root.choose-kit(); }
                }
                ToolbarButton {
                    x: 42px; y: 2px; enabled: root.kit-available && !root.img-busy;
                    label: "Геоданные"; glyph: @image-url("../foxy-slint/ui/icons/file-input.svg");
                    clicked => { root.choose-geodata(); }
                }
                ToolbarButton {
                    x: 86px; y: 2px; enabled: !root.img-busy;
                    label: "Открыть сессию"; glyph: @image-url("../foxy-slint/ui/icons/list.svg");
                    clicked => { root.open-session(); }
                }
                ToolbarButton {
                    x: 126px; y: 2px; enabled: !root.img-busy;
                    label: "Сохранить сессию"; glyph: @image-url("../foxy-slint/ui/icons/save.svg");
                    clicked => { root.save-session(); }
                }
                ToolbarButton {
                    x: 166px; y: 2px; enabled: !root.img-busy;
                    label: "Очистить сессию"; glyph: @image-url("../foxy-slint/ui/icons/eraser.svg");
                    clicked => { root.clear-session(); }
                }
                ToolbarButton {
                    x: max(204px, parent.width - 38px); y: 2px; enabled: !root.img-busy;
                    label: "Настройки"; glyph: @image-url("../foxy-slint/ui/icons/settings.svg");
                    clicked => { root.settings-open = true; root.dismiss-message(); }
                }
            }

            viewport := Rectangle {
                background: #d7d9d7;
                min-height: 48px; min-width: 48px;
                horizontal-stretch: 1; vertical-stretch: 1;
                clip: true;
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
                for tile in root.geo-tiles : Image {
                    x: tile.left * 1px; y: tile.top * 1px;
                    width: tile.tile-width * 1px; height: tile.tile-height * 1px;
                    image-fit: fill; source: tile.picture;
                }
                if root.geo-raster-active : Image {
                    width: parent.width; height: parent.height;
                    image-fit: fill; source: root.geo-raster;
                }
                for marker in root.geo-markers : Image {
                    x: marker.left * 1px; y: marker.top * 1px;
                    width: marker.tile-width * 1px; height: marker.tile-height * 1px;
                    image-fit: fill; source: marker.picture;
                }
                for label in root.wiki-labels : Rectangle {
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
                if root.grid-lines != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.grid-lines; stroke: root.grid-color; stroke-width: 1.5px;
                }
                if root.grid-nodes != "" : Path {
                    width: parent.width; height: parent.height;
                    viewbox-width: self.width / 1px; viewbox-height: self.height / 1px; fit: fill;
                    commands: root.grid-nodes; fill: root.grid-color;
                }
                for label in root.grid-labels : Rectangle {
                    x: label.left * 1px; y: label.top * 1px;
                    width: label.label-width * 1px; height: label.label-height * 1px;
                    background: #000000b3;
                    Text { x: 3px; width: parent.width - 6px; height: parent.height;
                        text: label.text; color: white; font-size: 13px; vertical-alignment: center; }
                }
                for label in root.geo-labels : Rectangle {
                    x: label.anchor-x * 1px; y: label.anchor-y * 1px;
                    width: 0px; height: 0px;
                    Rectangle {
                        x: -5px; y: -5px; width: 10px; height: 10px;
                        border-radius: 5px; border-width: 1px; border-color: #333;
                        background: label.background;
                    }
                    if label.name != "" : Rectangle {
                        x: -0.5px; y: -16px; height: 11px; width: 1px; background: #555;
                    }
                    if label.name != "" : Rectangle {
                        y: -40px; x: -self.width / 2;
                        width: max(40px, min(240px, geo-text.preferred-width + 16px));
                        height: 24px;
                        border-radius: 3px; border-color: #555; border-width: 1px;
                        background: label.background;
                        geo-text := Text {
                            x: 8px; width: parent.width - 16px; height: parent.height;
                            text: label.name; font-size: 13px; overflow: elide;
                            color: label.foreground; horizontal-alignment: center; vertical-alignment: center;
                        }
                    }
                }
                gesture := ScaleRotateGestureHandler {
                    x: 0px;
                    y: 0px;
                    width: parent.width;
                    height: parent.height;
                    started => {
                        drag.ready = false;
                        if (!root.img-busy && !root.settings-open) { root.pinch-start(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    updated => {
                        if (!root.img-busy && !root.settings-open) { root.pinch-move(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    ended => {
                        drag.ready = false;
                        root.pinch-end(false);
                    }
                    cancelled => {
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
                        pointer-event(event) => {
                            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                                self.ready = !gesture.active && !root.img-busy && !root.settings-open;
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            } else if (event.kind == PointerEventKind.up || event.kind == PointerEventKind.cancel) {
                                self.ready = false;
                            }
                        }
                        moved => {
                            if (self.pressed && self.ready && !gesture.active && !root.img-busy && !root.settings-open) {
                                root.pan-by(self.mouse-x / 1px - self.last-x, self.mouse-y / 1px - self.last-y);
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            }
                        }
                    }
                }
                // Overlay: the panel occupies only its own bounds and does
                // not resize the viewport. Maps stay accessible without a kit.
                if root.map-rows.length > 0 : Rectangle {
                    width: min(min(380px, max(0px, viewport.width - 16px)), max(240px, viewport.width * 0.86));
                    property <length> top-limit: 8px;
                    property <length> headers: root.kit-available ? 126px : 42px;
                    property <length> bottom-reserve: min(max(8px, viewport.height - self.top-limit - self.headers - (root.open-list == 0 ? 0px : self.row-height)),
                        root.operation-status != "" ? 122px : attribution.visible ? attribution.height + 8px : 8px);
                    property <length> limit-height: max(self.headers, viewport.height - self.top-limit - self.bottom-reserve);
                    property <length> row-height: root.open-list == 3 ? 42px : root.open-list == 1 ? 48px : 60px;
                    property <int> row-count: root.open-list == 3 ? root.map-rows.length :
                        root.open-list == 1 ? root.track-rows.length : root.point-rows.length;
                    property <length> body-height: root.open-list == 0 ? 0px :
                        max(0px, min(max(44px, self.row-count * self.row-height), self.limit-height - self.headers));
                    height: self.headers + self.body-height;
                    property <length> right-limit: max(8px, viewport.width - self.width - 8px);
                    property <length> bottom-limit: max(self.top-limit, viewport.height - self.height - self.bottom-reserve);
                    // Measure a three-digit caption (or the longest actual
                    // count) at the same font size as the header. Keep the
                    // leading icon and count visible at the viewport edge.
                    peek-count := Text {
                        visible: false;
                        text: "(" + max(999, max(root.map-rows.length, max(root.track-count, root.point-count))) + ")";
                        font-size: 15px;
                    }
                    property <length> peek-width: min(self.width, peek-count.preferred-width + 42px);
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
                    begin-move => { self.drag-x = self.expanded-x; self.drag-y = self.y; }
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
                        root.dismiss-message();
                    }
                    background: #282b30;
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
                        tracks: true; expanded: root.open-list == 1; enabled: !root.img-busy;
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
                    }
                    if root.kit-available : MobileObjectList {
                        x: 0px; y: 84px + (root.open-list == 3 ? parent.body-height : 0px) +
                            (root.open-list == 1 ? parent.body-height : 0px); width: parent.width;
                        expanded: root.open-list == 2; enabled: !root.img-busy;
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
                    }
                }
                attribution := Rectangle {
                    visible: root.xyz-active || (root.img-active && root.img-osm);
                    x: 6px; y: parent.height - self.height - 4px;
                    width: parent.width - 12px;
                    height: credit.preferred-height + 6px;
                    background: #ffffffcc;
                    credit := Text {
                        x: 3px; y: 3px; width: parent.width - 6px;
                        text: root.xyz-active ? root.online-credit : "© OpenStreetMap contributors · openstreetmap.org/copyright";
                        color: #333; font-size: 10px; wrap: word-wrap;
                    }
                }
                if !root.img-busy && root.operation-status == "" &&
                    ((root.img-active && root.img-problem != "") ||
                     (root.local-active && root.tile-pending == 0 && root.tile-ready == 0)) : Button {
                    x: 8px; y: parent.height - self.height - 52px;
                    text: "Вместить карту";
                    clicked => { root.fit-map(); }
                }
                if !root.img-busy && root.operation-status == "" &&
                    ((root.img-active && root.img-problem != "") ||
                     (root.local-active && (root.tile-failed > 0 || root.local-limited))) : Text {
                    x: 8px; y: parent.height - 110px; width: parent.width - 16px;
                    height: 22px; color: #a00000; font-size: 13px;
                    overflow: elide; text: root.img-active ? root.img-problem :
                        root.local-limited ? "Слишком много блоков · увеличьте масштаб" : "Ошибка чтения OZF2";
                }
                if root.operation-status != "" && !root.settings-open : Rectangle {
                    x: 8px; y: parent.height - self.height - 52px;
                    width: parent.width - 16px; height: 62px; border-radius: 6px;
                    background: #222222dd;
                    Text { x: 10px; y: 5px; width: parent.width - 20px; height: parent.height - 10px;
                        text: root.operation-status; wrap: word-wrap; overflow: elide; color: white;
                        font-size: 13px; vertical-alignment: center; }
                    TouchArea { enabled: !root.img-busy; clicked => { root.dismiss-message(); } }
                }

                if root.settings-open : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #25282d;
                    TouchArea { }
                    VerticalLayout {
                        padding: 14px; spacing: 10px;
                        HorizontalLayout {
                            spacing: 8px;
                            Text {
                                text: "Настройки"; color: white; font-size: 22px;
                                font-weight: 600; vertical-alignment: center;
                                horizontal-stretch: 1;
                            }
                            Button {
                                min-height: 44px;
                                text: "Закрыть"; enabled: !root.img-busy;
                                clicked => { root.settings-open = false; }
                            }
                        }
                        Rectangle { height: 1px; background: #52565b; }
                        ScrollView {
                            vertical-stretch: 1;
                            content-width: max(0px, self.width - 10px);
                            VerticalLayout {
                                padding: 4px; spacing: 10px;
                                Text { vertical-stretch: 0; text: "Рабочая папка"; color: white; font-size: 17px; }
                                Text { vertical-stretch: 0;
                                    text: root.workspace-name; color: #d3d9e3;
                                    font-size: 15px; wrap: word-wrap;
                                }
                                Button { min-height: 44px; vertical-stretch: 0;
                                    text: root.workspace-configured ? "Изменить папку…" : "Выбрать / создать папку…";
                                    enabled: !root.img-busy;
                                    clicked => { root.choose-root(); }
                                }
                                Text { vertical-stretch: 0;
                                    text: "Выберите папку Foxyxplorer внутри Документов. Если её нет, выберите Документы для создания папки и подтвердите доступ к ней.";
                                    color: #c3c6cb; font-size: 13px; wrap: word-wrap;
                                }
                                Rectangle { height: 1px; background: #52565b; }
                                Text { vertical-stretch: 0; text: "Карта Garmin IMG"; color: white; font-size: 17px; }
                                Text { vertical-stretch: 0;
                                    text: root.configured-img-name; color: #d3d9e3;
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
                                    color: #c3c6cb; font-size: 13px; wrap: word-wrap;
                                }
                                if root.operation-status != "" : Text { vertical-stretch: 0;
                                    text: root.operation-status; wrap: word-wrap;
                                    color: #f0cd89; font-size: 13px;
                                }
                                Rectangle { vertical-stretch: 1; }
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
    let pinch = Rc::new(Cell::new(None::<PinchSample>));
    let pan_camera = camera.clone();
    let pan_pinch = pinch.clone();
    let pan_ui = ui.as_weak();
    ui.on_pan_by(move |dx, dy| {
        if pan_pinch.get().is_some()
            || pan_ui
                .upgrade()
                .is_none_or(|ui| ui.get_img_busy() || ui.get_settings_open())
        {
            return;
        }
        let mut c = pan_camera.get();
        c.pan_by(f64::from(dx), f64::from(dy));
        pan_camera.set(c);
    });
    let start_pinch = pinch.clone();
    let start_ui = ui.as_weak();
    ui.on_pinch_start(move |x, y, s| {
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
        if ui.get_img_busy() || ui.get_settings_open() {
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
    ui.on_pinch_end(move |_| end_pinch.set(None));

    let action = Rc::new(RefCell::new(VecDeque::<Action>::new()));
    let a = action.clone();
    ui.on_choose_root(move || a.borrow_mut().push_back(Action::ChooseRoot));
    let a = action.clone();
    ui.on_clear_img(move || a.borrow_mut().push_back(Action::ClearImg));
    let a = action.clone();
    ui.on_choose_img(move || a.borrow_mut().push_back(Action::ChooseImg));
    let a = action.clone();
    ui.on_choose_kit(move || a.borrow_mut().push_back(Action::ChooseKit));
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

    let timer = Timer::default();
    let weak = ui.as_weak();
    let mobile = state.clone();
    let activity = app.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let Some(v) = current_viewport(&ui) else {
            return;
        };
        let mut mobile = mobile.borrow_mut();
        // Preserve distinct taps, even if Android delivers several events
        // before a frame. Callbacks never borrow the mobile state reentrantly.
        let pending: Vec<_> = action.borrow_mut().drain(..).collect();
        for action in pending {
            pinch.set(None);
            mobile.action(&ui, &activity, action);
        }
        mobile.tick(&ui, &activity, v);
    });
    ui.run().expect("run mobile map");
    drop(timer);
    state.borrow_mut().shutdown(&ui, &app);
}
