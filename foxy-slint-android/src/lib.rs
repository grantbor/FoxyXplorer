//! A5.13: FoxySync with a SAF-backed mirror and coordinator auto-import. Shared raster and grid adapters are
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
mod mobile_export;
mod mobile_foxydrop;
mod mobile_foxysync;
mod mobile_lists;
mod mobile_properties;
mod mobile_cleanup;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/desktop_cleanup.rs"]
mod desktop_cleanup;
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
    import { Button, ScrollView, ListView, LineEdit, ComboBox, Slider } from "std-widgets.slint";
    import { MobilePropertyForm, MobilePropertyState, MobileSwatch } from "ui/properties.slint";
    export { MobilePropertyState, MobileSwatch }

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
        marker: color, shown: bool, partial: bool, folder: bool, expanded: bool, selected: bool,
    }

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
        border-color: root.active ? #91b9ff : #59616a;
        background: root.active ? #315587 : touch.pressed ? #737d89 : #454b53;
        accessible-role: button;
        accessible-label: root.label;
        accessible-action-default => { root.clicked(); }
        Text {
            text: root.label; color: white; font-size: 13px;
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
        // Don't derive this width from the elided Text's own layout. A model
        // reset can otherwise leave the caption at its previous small size.
        property <length> count-width: root.count < 10 ? 24px : root.count < 100 ? 34px :
            root.count < 1000 ? 46px : root.count < 10000 ? 58px :
            root.count < 100000 ? 70px : root.count < 1000000 ? 82px : 106px;
        out property <length> caption-width: min(root.expanded ? (root.width < 300px ? 92px : 120px) :
            max(0px, root.width - 4px), max(52px, root.count-width + 34px));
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
        callback row-gesture(string,bool,float,float);
        callback dismiss-context();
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
            changed content-y => { root.dismiss-context(); }
            for item in root.items : Rectangle {
                height: root.row-height;
                background: item.folder ? #383e45 : item.selected ? #315587 : #282b30;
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
        in property <bool> running: false;
        in property <image> glyph;
        in property <string> label;
        in property <bool> enabled: true;
        callback clicked();
        width: 36px; height: 36px;
        border-radius: 5px;
        border-width: 1px;
        border-color: #454b53;
        background: !root.enabled ? #2b2e33 : touch.pressed ? #515b68 : root.running ? #24754f : #343940;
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
        title: "FoxyXplorer - Android A5.13";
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
        in property <[TileView]> geo-markers;
        in property <[GeoLabel]> geo-labels;
        in property <[GeoListRow]> track-rows;
        in property <[GeoListRow]> point-rows;
        in property <int> track-count;
        in property <int> point-count;
        in property <int> context-count;
        in property <bool> context-has-tracks;
        in property <bool> context-simplify;
        in property <bool> context-cleanup;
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
        in-out property <string> point-dialog-distance;
        in property <string> point-dialog-error;
        in property <string> point-measure-from;
        in property <string> point-measure-to;
        in property <string> point-measure-distance;
        in property <string> point-measure-bearing;
        changed point-dialog => { self.object-menu = 0; }
        in-out property <bool> prop-open;
        in property <MobilePropertyState> prop-data;
        in property <[MobileSwatch]> prop-track-colors;
        in property <[MobileSwatch]> prop-point-colors;
        in property <[MobileSwatch]> prop-more-colors;
        in property <[MobileSwatch]> prop-text-colors;
        in property <[string]> prop-categories;
        in property <string> prop-notice;
        changed prop-open => { self.object-menu = 0; }
        in property <float> context-x;
        in property <float> context-y;
        in property <[ExportFormatView]> export-formats;
        // 0 closed, 1 icon strip, 2 export, 3 coordinate formats.
        in-out property <int> object-menu;
        property <bool> export-to-file;
        changed open-list => { self.object-menu = 0; }
        changed settings-open => { self.object-menu = 0; }
        changed sync-open => { self.object-menu = 0; }
        changed drop-open => { self.object-menu = 0; }
        changed img-busy => { if (self.img-busy) { self.object-menu = 0; } }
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
        callback cancel-download();
        callback choose-geodata();
        callback open-session();
        callback save-session();
        callback clear-session();
        callback list-query(bool,string);
        callback list-group(bool,int);
        callback list-row(bool,string,bool);
        callback list-gesture(bool,string,bool,float,float);
        callback export-objects(string,bool);
        callback open-properties();
        callback center-context();
        callback delete-context();
        callback copy-track();
        callback set-simplify-tolerance(float);
        callback simplify-tracks();
        callback cleanup-track();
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
        callback edit-property(int,string);
        callback finish-properties(bool);
        callback save-properties(string);
        callback select-property-source;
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
                height: root.settings-open || root.drop-open || root.sync-open || root.prop-open || root.point-dialog != 0 ? 0px : 40px;
                vertical-stretch: 0;
                visible: !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && root.point-dialog == 0;
                clip: true;
                background: #282b30;
                property <length> button-size: min(36px, max(0px, (self.width - 4px) / 9));
                property <length> button-gap: self.width >= 360px ? 4px : 0px;
                property <length> step: self.button-size + self.button-gap;
                ToolbarButton {
                    x: 2px; y: 2px; width: parent.button-size; enabled: !root.img-busy;
                    label: "Скачать комплект"; glyph: @image-url("../foxy-slint/ui/icons/cloud-download.svg");
                    clicked => { root.choose-remote(); }
                }
                ToolbarButton {
                    x: 2px + parent.step; y: 2px; width: parent.button-size; enabled: !root.img-busy;
                    label: "Открыть комплект"; glyph: @image-url("../foxy-slint/ui/icons/map.svg");
                    clicked => { root.choose-kit(); }
                }
                ToolbarButton {
                    x: 2px + 2 * parent.step; y: 2px; width: parent.button-size; enabled: root.kit-available && !root.img-busy;
                    label: "Геоданные"; glyph: @image-url("../foxy-slint/ui/icons/file-input.svg");
                    clicked => { root.choose-geodata(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size - 5 * parent.step; y: 2px; width: parent.button-size; enabled: !root.img-busy;
                    label: "Открыть сессию"; glyph: @image-url("../foxy-slint/ui/icons/folder-open.svg");
                    clicked => { root.open-session(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size - 4 * parent.step; y: 2px; width: parent.button-size; enabled: !root.img-busy;
                    label: "Сохранить сессию"; glyph: @image-url("../foxy-slint/ui/icons/save.svg");
                    clicked => { root.save-session(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size - 3 * parent.step; y: 2px; width: parent.button-size; enabled: !root.img-busy;
                    label: "Очистить сессию"; glyph: @image-url("../foxy-slint/ui/icons/eraser.svg");
                    clicked => { root.clear-session(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size - 2 * parent.step; y: 2px;
                    width: parent.button-size; enabled: root.kit-available && !root.img-busy;
                    running: root.sync-active;
                    label: "FoxySync"; glyph: @image-url("../foxy-slint/ui/icons/folder-sync.svg");
                    clicked => { root.sync-show(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size - parent.step; y: 2px;
                    width: parent.button-size; enabled: root.kit-available && !root.img-busy && !root.sync-blocked;
                    running: root.drop-phase != 0;
                    label: "FoxyDrop"; glyph: @image-url("../foxy-slint/ui/icons/download.svg");
                    clicked => { root.drop-show(); }
                }
                ToolbarButton {
                    x: parent.width - 2px - parent.button-size; y: 2px; width: parent.button-size; enabled: !root.img-busy;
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
                                root.object-menu = 0;
                                self.ready = !gesture.active && !root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only));
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            } else if (event.kind == PointerEventKind.up || event.kind == PointerEventKind.cancel) {
                                self.ready = false;
                            }
                        }
                        moved => {
                            if (self.pressed && self.ready && !gesture.active && !root.img-busy && !root.settings-open && !root.drop-open && !root.sync-open && !root.prop-open && (root.point-dialog == 0 || (root.point-dialog == 3 && root.review-map-only))) {
                                root.pan-by(self.mouse-x / 1px - self.last-x, self.mouse-y / 1px - self.last-y);
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            }
                        }
                    }
                }
                // Overlay: the panel occupies only its own bounds and does
                // not resize the viewport. Maps stay accessible without a kit.
                if root.map-rows.length > 0 && root.point-dialog != 3 : Rectangle {
                    width: min(min(316px, max(0px, viewport.width - 16px)), max(240px, viewport.width * 0.86));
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
                        row-gesture(key,long,x,y) => { root.list-gesture(true,key,long,x,y); }
                        dismiss-context => { root.object-menu = 0; }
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
                        row-gesture(key,long,x,y) => { root.list-gesture(false,key,long,x,y); }
                        dismiss-context => { root.object-menu = 0; }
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
                if root.operation-status != "" && !root.settings-open && root.point-dialog != 3 : Rectangle {
                    x: 8px; y: parent.height - self.height - 52px;
                    width: parent.width - 16px; height: root.download-active ? 102px : 62px; border-radius: 6px;
                    background: #222222dd;
                    Text { x: 10px; y: 5px; width: parent.width - 20px; height: root.download-active ? 52px : parent.height - 10px;
                        text: root.operation-status; wrap: word-wrap; overflow: elide; color: white;
                        font-size: 13px; vertical-alignment: center; }
                    TouchArea { enabled: !root.img-busy; clicked => { root.dismiss-message(); } }
                    if root.download-active : Button {
                        x: 10px; y: parent.height - 44px; width: parent.width - 20px; height: 36px;
                        text: "Отмена";
                        clicked => { root.cancel-download(); }
                    }
                }

                if root.object-menu > 0 && !root.img-busy && !root.settings-open &&
                        !root.sync-open && !root.drop-open && !root.prop-open && root.point-dialog == 0 : context-strip := Rectangle {
                    property <bool> single-point: root.context-count == 1 && !root.context-has-tracks;
                    property <bool> pair: root.context-count == 2 && !root.context-has-tracks;
                    property <int> icon-count: (root.context-count == 1 ? (self.single-point ? 7 : 6) : (self.pair ? 6 : 5))
                        + (root.context-has-tracks ? (root.context-count == 1 ? 2 : 1) : 0);
                    property <length> icon-side: min(40px, max(24px, (self.width - 8px -
                        4px * (self.icon-count - 1) - (root.context-count > 1 ? 34px : 0px)) / self.icon-count));
                    width: min(viewport.width - 12px, root.object-menu == 1 ?
                        (self.icon-count * 44px + 4px + (root.context-count > 1 ? 34px : 0px)) : 304px);
                    height: root.object-menu == 1 ? 48px : root.object-menu == 2 ? 92px : 172px;
                    property <length> finger-x: root.context-x * 1px - viewport.absolute-position.x;
                    property <length> finger-y: root.context-y * 1px - viewport.absolute-position.y;
                    x: max(6px, min(self.finger-x - self.width / 2, viewport.width - self.width - 6px));
                    y: max(6px, min(self.finger-y + 14px + self.height <= viewport.height - 6px ?
                        self.finger-y + 14px : self.finger-y - self.height - 14px,
                        viewport.height - self.height - 6px));
                    background: #282b30; border-color: #69727d; border-width: 1px; border-radius: 6px;
                    drop-shadow-blur: 7px; drop-shadow-offset-y: 2px; drop-shadow-color: #000000aa;
                    // Isolate only the strip, not the surrounding list/map.
                    TouchArea { }
                    if root.object-menu == 1 : HorizontalLayout {
                        padding: 4px; spacing: 4px;
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/settings.svg");
                            label: "Свойства"; enabled: root.context-count == 1;
                            clicked => { root.open-properties(); }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: root.context-count == 1 && !root.context-has-tracks ?
                                @image-url("../foxy-slint/ui/icons/diamond-plus.svg") :
                                @image-url("../foxy-slint/ui/icons/scan-eye.svg");
                            label: "В центр";
                            clicked => { root.center-context(); }
                        }
                        if root.context-count == 1 : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("icons/copy.svg");
                            label: context-strip.single-point ? "Копировать координаты" : "Копировать трек";
                            clicked => { if (context-strip.single-point) { root.object-menu = 3; } else { root.copy-track(); } }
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
                        if root.context-has-tracks : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/funnel.svg");
                            label: "Упростить треки"; enabled: root.context-simplify;
                            clicked => { root.simplify-tracks(); }
                        }
                        if root.context-has-tracks && root.context-count == 1 : ListIcon {
                            width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/broom-sparkles.svg");
                            label: "Очистить трек"; enabled: root.context-cleanup;
                            clicked => { root.cleanup-track(); }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/save.svg"); label: "Export";
                            clicked => { root.export-to-file = false; root.object-menu = 2; }
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/trash.svg"); label: "Удалить";
                            clicked => { root.delete-context(); }
                        }
                        if root.context-count > 1 : Text {
                            text: root.context-count; font-size: 15px; color: white;
                            horizontal-alignment: center; vertical-alignment: center;
                        }
                        ListIcon { width: context-strip.icon-side;
                            glyph: @image-url("../foxy-slint/ui/icons/x.svg"); label: "Закрыть";
                            clicked => { root.object-menu = 0; }
                        }
                    }
                    if root.object-menu == 3 : VerticalLayout {
                        padding: 5px; spacing: 4px;
                        HorizontalLayout {
                            Text { text: "Копировать координаты"; color: white; vertical-alignment: center; }
                            ListIcon { width: 36px; height: 36px; glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                label: "Закрыть"; clicked => { root.object-menu = 0; } }
                        }
                        for format[index] in ["DD · Градусы", "DM · Градусы и минуты", "DMS · Градусы, минуты, секунды"] : Button {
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
                            ListIcon {
                                width: 36px; height: 36px;
                                glyph: @image-url("../foxy-slint/ui/icons/x.svg"); label: "Закрыть";
                                clicked => { root.object-menu = 0; }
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
                    background: #25282d;
                    TouchArea { }
                    VerticalLayout {
                        padding: 14px; spacing: 10px;
                        HorizontalLayout {
                            Text { text: "FoxySync"; color: white; font-size: 22px;
                                font-weight: 600; vertical-alignment: center; horizontal-stretch: 1; }
                            Button { min-height: 44px; text: "Закрыть";
                                clicked => { root.sync-forget-armed = false; root.sync-open = false; } }
                        }
                        Rectangle { height: 1px; background: #52565b; }
                        ScrollView {
                            vertical-stretch: 1;
                            content-width: max(0px, self.width - 10px);
                            VerticalLayout {
                                padding: 4px; spacing: 10px;
                                Text { text: root.sync-folder; color: #d3d9e3; wrap: word-wrap; }
                                Text { text: "Роль"; color: white; font-size: 17px; }
                                ComboBox {
                                    min-height: 44px;
                                    model: ["Оперативный картограф", "Координатор поиска"];
                                    current-index: root.sync-role;
                                    enabled: !root.sync-active && !root.img-busy;
                                    selected(s) => { root.sync-role = self.current-index; root.sync-forget-armed = false; }
                                }
                                if root.sync-role == 0 : VerticalLayout {
                                    spacing: 5px;
                                    Text { text: "IP координатора"; color: white; }
                                    LineEdit {
                                        min-height: 44px;
                                        enabled: !root.sync-active && !root.img-busy;
                                        text <=> root.sync-peer-ip;
                                        placeholder-text: "Автоматический поиск";
                                    }
                                    Text { text: "Пустое поле — автоматический поиск в локальной сети.";
                                        color: #c3c6cb; font-size: 13px; wrap: word-wrap; }
                                }
                                if root.sync-role == 1 : VerticalLayout {
                                    spacing: 5px;
                                    Text { text: "Мой IP-адрес"; color: white; }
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
                                Button { min-height: 44px;
                                    enabled: !root.sync-stopping && !root.img-busy;
                                    text: root.sync-stopping ? "Остановка…" : root.sync-active ? "Остановить" : "Старт";
                                    clicked => { if (root.sync-active) { root.sync-stop(); } else { root.sync-start(); } }
                                }
                                Text { text: root.sync-status; color: root.sync-phase == 3 ? #8cdda9 : #d3d9e3; wrap: word-wrap; }
                                if root.sync-code != "" : VerticalLayout {
                                    spacing: 8px;
                                    Text { text: "Сравните код на обоих устройствах"; color: white; wrap: word-wrap; }
                                    Text { text: root.sync-code; color: #f0cd89; font-size: 28px;
                                        horizontal-alignment: center; font-weight: 600; }
                                    Button { min-height: 44px; enabled: !root.sync-confirmed && !root.img-busy;
                                        text: root.sync-confirmed ? "Код подтверждён" : "Код совпадает";
                                        clicked => { root.sync-confirm(root.sync-code); } }
                                }
                                if root.sync-pinned && !root.sync-active : Button {
                                    min-height: 44px; enabled: !root.img-busy;
                                    text: root.sync-forget-armed ? "Подтвердить сброс сопряжения" : "Забыть сопряжённое устройство";
                                    clicked => {
                                        if (root.sync-forget-armed) { root.sync-forget(); }
                                        else { root.sync-forget-armed = true; }
                                    }
                                }
                                if root.sync-details != "" : Text { text: root.sync-details; color: #f0cd89; wrap: word-wrap; }
                                if root.sync-events != "" : Text { text: root.sync-events; color: #d3d9e3; wrap: word-wrap; }
                                if root.operation-status != "" : Text { text: root.operation-status; color: #c3c6cb; wrap: word-wrap; }
                                Rectangle { vertical-stretch: 1; }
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
                        background: #282b30; border-color: #69727d;
                        border-width: 1px; border-radius: 6px;
                        TouchArea { }
                        drop-layout := VerticalLayout {
                            padding: 14px; spacing: 10px;
                            HorizontalLayout {
                                height: 36px;
                                Text { text: "FoxyDrop"; color: white; font-size: 22px;
                                    font-weight: 600; vertical-alignment: center; horizontal-stretch: 1; }
                                Button { text: "×"; width: 36px; accessible-label: "Закрыть";
                                    clicked => { root.drop-open = false; } }
                            }
                            Rectangle { height: 1px; background: #52565b; }
                            ScrollView {
                                vertical-stretch: 1;
                                min-height: 36px; preferred-height: drop-content.preferred-height;
                                horizontal-scrollbar-policy: always-off;
                                content-width: max(0px, self.width - 10px);
                                drop-content := VerticalLayout {
                                    padding: 4px; spacing: 10px;
                                    HorizontalLayout {
                                        spacing: 8px; min-height: max(28px, drop-folder-label.preferred-height);
                                        Text { text: "Папка приёма"; color: white; font-size: 17px;
                                            vertical-alignment: center; }
                                        drop-folder-label := Text { text: root.drop-folder; color: #d3d9e3; font-size: 15px;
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
                                        color: #f0cd89; wrap: word-wrap;
                                    }
                                    if root.drop-phase == 2 : VerticalLayout {
                                        spacing: 8px;
                                        Text { text: root.drop-url; color: white; horizontal-alignment: center;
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
                                    Text { color: root.drop-phase == 2 ? #8cdda9 : #d3d9e3; font-size: 15px;
                                        text: root.drop-phase == 2 ? "Ожидание файлов" : root.drop-phase == 1 ? "Запуск…" :
                                              root.drop-phase == 3 ? "Завершение приёма…" : "Сервер остановлен";
                                        wrap: word-wrap;
                                    }
                                    Text { text: "Получено файлов: " + root.drop-saved; color: white; font-size: 15px; }
                                    if root.drop-error != "" : Text { text: root.drop-error; color: #f0cd89; wrap: word-wrap; }
                                    Text { text: "Приём без авторизации — используйте доверенную локальную сеть.";
                                        color: #c3c6cb; font-size: 13px; wrap: word-wrap; }
                                    Text { text: "Закрытие окна не останавливает сервер.";
                                        color: #c3c6cb; font-size: 13px; wrap: word-wrap; }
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
                                clicked => { root.set-simplify-tolerance(root.simplify-tenths); root.settings-open = false; }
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
                                Rectangle { height: 1px; background: #52565b; }
                                Text { vertical-stretch: 0; text: "Допуск упрощения"; color: white; font-size: 17px; }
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
                                        font-size: 17px; color: white;
                                    }
                                }
                                Rectangle { height: 1px; background: #52565b; }
                                Text { vertical-stretch: 0; text: "FTP · геоданные"; color: white; font-size: 17px; }
                                Button { min-height: 44px; vertical-stretch: 0;
                                    text: "FTP-профиль…";
                                    enabled: !root.img-busy;
                                    clicked => { root.edit-ftp(); }
                                }
                                Text { vertical-stretch: 0;
                                    text: "Необязательно. FTP используется для проверки геоданных; комплект скачивается по HTTPS.";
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
                // Review uses the original TrackTable source rows. It is not
                // a second geodata editor; the controller owns the revision.
                if root.point-dialog == 3 : Rectangle {
                    width: parent.width; height: parent.height;
                    background: #25282d; visible: !root.review-map-only;
                    TouchArea { }
                    VerticalLayout {
                        x: 0px; y: 0px; width: parent.width; height: parent.height;
                        padding: 8px; spacing: 5px;
                        HorizontalLayout {
                            spacing: 6px;
                            VerticalLayout {
                                horizontal-stretch: 1; spacing: 2px;
                                Text { text: root.review-kind; color: white; font-size: 18px; font-weight: 600; }
                                Text { text: root.review-name; color: #d3d9e3; font-size: 14px; overflow: elide; }
                            }
                            ListIcon { glyph: @image-url("../foxy-slint/ui/icons/x.svg");
                                label: "Закрыть"; enabled: !root.img-busy; clicked => { root.review-close(); } }
                        }
                        ScrollView {
                            height: min(76px, max(36px, report.preferred-height + 8px));
                            content-width: max(0px, self.width - 8px);
                            content-height: max(self.height, report.preferred-height);
                            horizontal-scrollbar-policy: always-off;
                            report := Text { x: 2px; y: 0px; width: max(0px, parent.width - 4px);
                                height: self.preferred-height; vertical-alignment: top; text: root.review-notice;
                                color: #f0cd89; font-size: 14px; wrap: word-wrap; }
                        }
                        HorizontalLayout {
                            spacing: 4px;
                            Text { text: "Выбрано " + root.review-selected + " / " + root.review-total +
                                    (root.review-hidden-selected > 0 ? "\nСкрыто: " + root.review-hidden-selected : "");
                                color: white; font-size: 14px; vertical-alignment: center; horizontal-stretch: 1; }
                            Button { text: root.review-only-suggested ? "Все точки" : "Найденные";
                                enabled: root.review-suggested > 0 && !root.img-busy;
                                min-height: 36px; clicked => { root.review-filter(!root.review-only-suggested); } }
                            ListIcon { width: 36px; height: 36px;
                                glyph: @image-url("../foxy-slint/ui/icons/square-dashed-x.svg");
                                label: "Снять выделение"; enabled: root.review-selected > 0 && !root.img-busy;
                                clicked => { root.review-clear(); } }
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
                                background: item.selected ? #315587 : #282b30;
                                accessible-role: list-item;
                                Rectangle { x: 0px; y: 0px; width: 3px; height: parent.height; background: item.suggested ? #f0b660 : transparent; }
                                Rectangle {
                                    x: 8px; y: 0px; width: max(0px, parent.width - 64px); height: parent.height;
                                    Text { x: 2px; y: 2px; width: parent.width - 4px; height: 18px;
                                        text: "#" + item.number + "  ·  " + item.datetime;
                                        color: white; font-size: 13px; overflow: elide; }
                                    Text { x: 2px; y: 20px; width: parent.width - 4px; height: 18px;
                                        text: item.coordinates; color: white; font-size: 14px; overflow: elide; }
                                    Text { x: 2px; y: 38px; width: parent.width - 4px; height: 28px;
                                        text: item.metrics; color: #d3d9e3; font-size: 12px; wrap: word-wrap; overflow: elide; }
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
                                Rectangle { y: parent.height - 1px; width: parent.width; height: 1px; background: #454b53; }
                            }
                        }
                        if viewport.width < 580px : HorizontalLayout {
                            spacing: 4px;
                            Button { text: "Разорвать"; min-height: 38px; enabled: root.review-can-break && !root.img-busy;
                                clicked => { root.review-edit(0); } }
                            Button { text: "Соединить"; min-height: 38px; enabled: root.review-can-join && !root.img-busy;
                                clicked => { root.review-edit(1); } }
                        }
                        if viewport.width < 580px : HorizontalLayout {
                            spacing: 4px;
                            Button { text: "Удалить"; min-height: 38px; enabled: root.review-selected > 0 && !root.img-busy;
                                clicked => { root.review-edit(2); } }
                            Button { text: "Удалить с разрывом"; min-height: 38px; enabled: root.review-selected > 0 && !root.img-busy;
                                clicked => { root.review-edit(3); } }
                        }
                        if viewport.width < 580px : Button { text: "Повторить очистку"; enabled: !root.img-busy; min-height: 40px;
                            clicked => { root.review-repeat(); } }
                        if viewport.width >= 580px : HorizontalLayout {
                            spacing: 4px;
                            Button { text: "Разорвать"; min-height: 38px; enabled: root.review-can-break && !root.img-busy;
                                clicked => { root.review-edit(0); } }
                            Button { text: "Соединить"; min-height: 38px; enabled: root.review-can-join && !root.img-busy;
                                clicked => { root.review-edit(1); } }
                            Button { text: "Удалить"; min-height: 38px; enabled: root.review-selected > 0 && !root.img-busy;
                                clicked => { root.review-edit(2); } }
                            Button { text: "Удалить с разрывом"; min-height: 38px; enabled: root.review-selected > 0 && !root.img-busy;
                                clicked => { root.review-edit(3); } }
                            Button { text: "Повторить очистку"; enabled: !root.img-busy; min-height: 38px;
                                clicked => { root.review-repeat(); } }
                        }
                    }
                }
                if root.point-dialog == 3 && root.review-map-only : Rectangle {
                    x: 0px; y: 0px; width: parent.width; height: 44px;
                    background: #282b30;
                    HorizontalLayout {
                        padding: 4px; spacing: 6px;
                        Text { text: root.review-name; color: white; font-size: 14px;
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
                        background: #282b30; border-color: #69727d; border-width: 1px; border-radius: 6px;
                        clip: true;
                        ScrollView {
                            x: 8px; y: 8px; width: parent.width - 16px; height: parent.height - 16px;
                            horizontal-scrollbar-policy: always-off;
                            content-width: self.width;
                            content-height: max(self.height, content.preferred-height);
                            content := VerticalLayout {
                                width: parent.width; spacing: 7px; padding: 4px;
                                Text { text: root.point-dialog == 1 ? "Проекция WPT" : "Измерение между точками";
                                    color: white; font-size: 18px; font-weight: 600; wrap: word-wrap; }
                                if root.point-dialog == 1 : VerticalLayout {
                                    spacing: 7px;
                                    Text { text: root.point-dialog-name; color: white; wrap: word-wrap; font-size: 15px; }
                                    Text { text: "Магнитное склонение в центре карты: " + root.point-dialog-declination;
                                        color: #d3d9e3; wrap: word-wrap; font-size: 14px; }
                                    HorizontalLayout {
                                        spacing: 8px;
                                        VerticalLayout {
                                            spacing: 3px; horizontal-stretch: 1;
                                            Text { text: "Магнитный азимут (°)"; color: #d3d9e3; wrap: word-wrap; font-size: 14px; }
                                            LineEdit { text <=> root.point-dialog-azimuth; min-height: 40px; min-width: 0px;
                                                accessible-label: "Магнитный азимут"; }
                                        }
                                        VerticalLayout {
                                            spacing: 3px; horizontal-stretch: 1;
                                            Text { text: "Расстояние (м)"; color: #d3d9e3; wrap: word-wrap; font-size: 14px; }
                                            LineEdit { text <=> root.point-dialog-distance; min-height: 40px; min-width: 0px;
                                                accessible-label: "Расстояние (м)"; }
                                        }
                                    }
                                    if root.point-dialog-error != "" : Text { text: root.point-dialog-error; color: #ffb098; wrap: word-wrap; }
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
                                    Text { text: "От: " + root.point-measure-from; color: white; font-size: 15px; wrap: word-wrap; }
                                    Text { text: "До: " + root.point-measure-to; color: white; font-size: 15px; wrap: word-wrap; }
                                    HorizontalLayout {
                                        Text { text: "Расстояние:"; color: #d3d9e3; font-size: 15px; vertical-alignment: center; }
                                        Text { text: root.point-measure-distance; font-size: 20px; color: #83b9ff; horizontal-alignment: right; }
                                    }
                                    HorizontalLayout {
                                        Text { text: "Магн. азимут:"; color: #d3d9e3; font-size: 15px; vertical-alignment: center; }
                                        Text { text: root.point-measure-bearing; font-size: 20px; color: #ffa64d; horizontal-alignment: right; }
                                    }
                                    Button { text: "Закрыть"; min-height: 42px; clicked => { root.finish-point-dialog(false,"",""); } }
                                }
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
    ui.on_pinch_end(move |_| end_pinch.set(None));

    let action = Rc::new(RefCell::new(VecDeque::<Action>::new()));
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
    ui.on_simplify_tracks(move || a.borrow_mut().push_back(Action::SimplifyTracks));
    let a = action.clone();
    ui.on_cleanup_track(move || a.borrow_mut().push_back(Action::CleanupTrack));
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
