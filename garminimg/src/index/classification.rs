//! Search semantics, not rendering or an assertion of real-world identity.
//! Standard codes follow the classic cGPSmapper tables; settlement and
//! transport conventions reuse the Foxy Search type definitions. The
//! LizaAlert overrides were checked against LIZAALER.TYP (FID 777, PID 1).
//! Other families may redefine even standard codes. Unknown/ambiguous
//! codes remain searchable; neither classification nor a category match
//! authorizes merging two entries.
use super::Entry;
use crate::{Kind, universal::settlement_point};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapFamily {
    Standard,
    LizaAlert,
}

/// Stable, language-neutral identifiers. UI translations belong in Foxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Settlement,
    Road,
    Water,
    Transport,
    Nature,
    Infrastructure,
    Services,
    Poi,
    Address,
    Other,
}
impl Category {
    pub const ALL: [Self; 10] = [Self::Settlement, Self::Road, Self::Water,
        Self::Transport, Self::Nature, Self::Infrastructure, Self::Services,
        Self::Poi, Self::Address, Self::Other];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Settlement => "settlement", Self::Road => "road",
            Self::Water => "water", Self::Transport => "transport",
            Self::Nature => "nature", Self::Infrastructure => "infrastructure",
            Self::Services => "services", Self::Poi => "poi",
            Self::Address => "address", Self::Other => "other",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }
}

// Keep a finer semantic distinction for future geographic grouping: a broad
// category alone would confuse e.g. a river with a lake, a railway with a
// station, or a subway station with its entrance. The original kind/code
// remain available to callers, including for every unknown class.
macro_rules! classes {
    ($($variant:ident => ($category:ident, $id:literal)),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum ObjectClass { $($variant),+ }
        impl ObjectClass {
            pub const fn category(self) -> Category {
                match self { $(Self::$variant => Category::$category),+ }
            }
            pub const fn id(self) -> &'static str {
                match self { $(Self::$variant => $id),+ }
            }
        }
    }
}
classes! {
    Settlement => (Settlement, "settlement"),
    Neighbourhood => (Settlement, "neighbourhood"),
    Road => (Road, "road"),
    Trail => (Road, "trail"),
    Watercourse => (Water, "watercourse"),
    Waterbody => (Water, "waterbody"),
    WaterFeature => (Water, "water_feature"),
    Spring => (Water, "spring"),
    Wetland => (Water, "wetland"),
    Railway => (Transport, "railway"),
    RailwayStation => (Transport, "railway_station"),
    MetroStation => (Transport, "metro_station"),
    MetroEntrance => (Transport, "metro_entrance"),
    TransitStop => (Transport, "transit_stop"),
    Airport => (Transport, "airport"),
    Ferry => (Transport, "ferry"),
    Transport => (Transport, "transport"),
    Locality => (Nature, "locality"),
    Forest => (Nature, "forest"),
    Terrain => (Nature, "terrain"),
    Park => (Nature, "park"),
    Bridge => (Infrastructure, "bridge"),
    Culvert => (Infrastructure, "culvert"),
    Pipeline => (Infrastructure, "pipeline"),
    PowerLine => (Infrastructure, "power_line"),
    Building => (Infrastructure, "building"),
    DrinkingWater => (Infrastructure, "drinking_water"),
    Infrastructure => (Infrastructure, "infrastructure"),
    Medical => (Services, "medical"),
    Emergency => (Services, "emergency"),
    Fuel => (Services, "fuel"),
    Service => (Services, "service"),
    Religious => (Poi, "religious"),
    Monument => (Poi, "monument"),
    Cemetery => (Poi, "cemetery"),
    Poi => (Poi, "poi"),
    Address => (Address, "address"),
    Boundary => (Other, "boundary"),
    MapBackground => (Other, "map_background"),
    Unknown => (Other, "unknown"),
}

impl Entry {
    pub fn object_class(&self, family: MapFamily) -> ObjectClass {
        classify(self.kind, self.type_code, family)
    }
}

/// No allocation, I/O, name heuristics or index mutation. The family must
/// come from known map provenance, not from an individual feature's code.
/// For unknown producers, standard meanings are only a best-effort default.
pub fn classify(kind: Kind, code: u32, family: MapFamily) -> ObjectClass {
    if family == MapFamily::LizaAlert {
        if let Some(class) = liza_class(kind, code) { return class; }
    }
    standard_class(kind, code)
}

fn standard_class(kind: Kind, code: u32) -> ObjectClass {
    use ObjectClass::*;
    match kind {
        Kind::Point | Kind::IndexedPoint => match code {
            // Same settlement convention as Foxy Search, plus the remaining
            // documented classic city-name types (not region-name codes).
            c if settlement_point(c) || ((0x0c00..=0x1100).contains(&c) && c & 0xff == 0) => Settlement,
            0x1400..=0x153f | 0x1e00..=0x1e3f | 0x2800..=0x283f => Locality,
            0x2f08 => TransitStop,
            0x2f17 => RailwayStation,
            0x2f16 | 0x4300..=0x433f | 0x4d00..=0x4d3f => Transport,
            0x2f04 | 0x5900..=0x593f => Airport,
            0x2f01 | 0x4400..=0x443f => Fuel,
            0x3002 | 0x6408 | 0x4b00..=0x4b3f => Medical,
            0x3001 | 0x3008 => Emergency,
            0x5000..=0x503f | 0x6414 => DrinkingWater,
            0x6401 => Bridge,
            0x6402 => Building,
            0x6403 => Cemetery,
            0x6404 => Religious,
            0x6400 | 0x6406 | 0x6407 | 0x6409 | 0x640b..=0x640d |
            0x6411 | 0x6413 | 0x5500..=0x553f => Infrastructure,
            0x6405 | 0x640f | 0x6410 => Service,
            0x6412 => Trail,
            0x640a | 0x6415 => Locality,
            0x6416 => Neighbourhood,
            0x640e | 0x6612 => Park,
            0x6503 | 0x6507 | 0x650d | 0x650f | 0x6510 => Waterbody,
            0x6501 | 0x6505 | 0x6506 | 0x6512 => Watercourse,
            0x6511 => Spring,
            0x6513 => Wetland,
            0x650b => Transport,
            0x6502 | 0x650a | 0x650c => Terrain,
            0x6500 | 0x6504 | 0x6508 | 0x6509 | 0x650e => WaterFeature,
            0x660a | 0x6618 => Forest,
            0x6600..=0x6618 | 0x6300 => Terrain,
            0x2a00..=0x2f1f | 0x3000..=0x3009 => Poi,
            _ => Unknown,
        },
        Kind::Line => match code {
            0x01..=0x0c => Road,
            0x16 => Trail,
            0x14 => Railway,
            0x18 | 0x1f | 0x26 => Watercourse,
            0x15 => WaterFeature, // shoreline, not a river
            0x1a | 0x1b => Ferry,
            0x1c..=0x1e => Boundary,
            0x20..=0x22 => Terrain,
            0x23..=0x25 => WaterFeature,
            0x27 => Airport,
            0x28 => Pipeline,
            0x29 => PowerLine,
            _ => Unknown,
        },
        Kind::Polygon => match code {
            0x01..=0x03 => Settlement,
            0x05..=0x06 | 0x09 => Transport,
            0x07 | 0x0e => Airport,
            0x08 | 0x0a => Poi,
            0x0b => Medical,
            0x04 | 0x0c => Infrastructure,
            0x0d => Boundary,
            0x13 => Building,
            0x14..=0x17 | 0x1e..=0x20 => Park,
            0x18 | 0x19 => Poi,
            0x1a => Cemetery,
            0x28 | 0x32 | 0x3c..=0x44 => Waterbody,
            0x46..=0x49 => Watercourse,
            0x4c => WaterFeature, // intermittent river OR lake
            0x4d | 0x4e | 0x4f | 0x52 | 0x53 => Terrain,
            0x50 => Forest,
            0x51 => Wetland,
            0x4a | 0x4b => MapBackground,
            _ => Unknown,
        },
    }
}

// The original embedded TYP explicitly overrides several standard meanings.
// A deliberately unknown override blocks the standard fallback where the
// producer's definition is unclear (e.g. 0x11700 has conflicting translations).
fn liza_class(kind: Kind, code: u32) -> Option<ObjectClass> {
    use ObjectClass::*;
    Some(match kind {
        Kind::Point | Kind::IndexedPoint => match code {
            0x0a00 => Locality, // named tract, not necessarily a settlement
            0x1600 => Infrastructure,
            0x2b05 | 0x2b06 | 0x1151a | 0x1151b => Infrastructure,
            0x2c01 => Address,
            0x2c02 | 0x5201 | 0x5202 => Monument,
            0x2c0b | 0x11701..=0x11704 => Religious,
            0x2e05 => Medical,
            0x2e06 => Service,
            0x2f12 | 0x11705 => Emergency,
            0x5001 | 0x3302 | 0x11511 | 0x11700 => Unknown,
            0x5200 => Poi,
            0x5400 | 0x6511 => Spring,
            0x6400 => Transport, // level crossing
            0x6406 => Infrastructure, // ford, not a generic crossing
            0x640b | 0x640c | 0x6411 | 0x6412 | 0x641b => Infrastructure,
            0x6503 | 0x650f => Waterbody,
            0x650d => WaterFeature, // only a generic water-object description
            0x650a | 0x6601 | 0x6615 | 0x1040c | 0x11604 => Terrain,
            0x6612 => Boundary,
            0x6513 => Wetland,
            0x10601 => Infrastructure, // gate
            0x11017 => MetroEntrance,
            0x11500 => Boundary,
            0x1150f => MetroStation,
            0x11601 => RailwayStation,
            0x11603 => Fuel,
            0x11605 => Building, // ruins
            0x11606 | 0x11607 => TransitStop,
            _ => return None,
        },
        Kind::Line => match code {
            0x0b => Railway, // abandoned railway, not highway connector
            0x0d | 0x10..=0x13 | 0x10f19 | 0x11501 | 0x11503 => Road,
            0x0e | 0x11502 | 0x11509 => Terrain, // cutline
            0x11504 | 0x11505 => Trail,
            0x0f | 0x1001e | 0x1001f => WaterFeature,
            0x10106 => Forest,
            0x1010a | 0x1010e | 0x10f17 | 0x10f1e | 0x11507 => Terrain,
            0x10107 | 0x10108 => Infrastructure, // embankment (LIZAALER.TYP)
            0x10109 | 0x1010c | 0x10f12 | 0x10f1a => Infrastructure,
            0x1010d => Building,
            0x10f00..=0x10f04 | 0x10f14 | 0x10f15 | 0x10f1b | 0x10f1c => Transport,
            0x10f05 | 0x10f13 => Railway,
            0x10f06 => Airport,
            0x10f11 => Unknown, // direction marker, not a road object
            0x10f16 | 0x10f18 => Bridge,
            0x10f1d | 0x11508 => Watercourse,
            0x10f1f => Park, // national-park boundary in LIZAALER.TYP
            0x2a => Boundary,
            0x11506 => Culvert,
            _ => return None,
        },
        Kind::Polygon => match code {
            0x0e => Unknown, // no confirmed Liza definition
            0x0f | 0x10102 | 0x10f03 | 0x10f10 => Infrastructure,
            0x10 | 0x55 => Neighbourhood,
            0x15 | 0x10100 | 0x10101 | 0x10c02 | 0x10f14 | 0x10f15 | 0x10f17 => Forest,
            0x18 | 0x1b | 0x52 | 0x53 | 0x10c06 | 0x10f00 | 0x10f12..=0x10f13 | 0x10f16 => Terrain,
            0x21 | 0x10612 | 0x10f0b | 0x10f0c | 0x10f19 => Poi,
            0x23 | 0x10909 | 0x10f11 => Transport,
            0x3e => Poi, // pool, not a lake
            0x40 | 0x10f02 => Waterbody,
            0x54 => Locality,
            0x10f01 => Wetland,
            0x10f18 => WaterFeature,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ObjectClass::*;
    use crate::Coord;

    #[test]
    fn eltsovka_settlement_and_watercourse_are_distinct() {
        for family in [MapFamily::Standard, MapFamily::LizaAlert] {
            for k in [Kind::Point, Kind::IndexedPoint] {
                assert_eq!(classify(k, 0x0500, family), Settlement);
            }
            assert_eq!(classify(Kind::Polygon, 0x03, family), Settlement);
            assert_eq!(classify(Kind::Line, 0x1f, family), Watercourse);
            assert_eq!(classify(Kind::Polygon, 0x46, family), Watercourse);
            assert_eq!(classify(Kind::Polygon, 0x3c, family), Waterbody);
        }
        assert_ne!(Settlement.category(), Watercourse.category());
        assert_ne!(Waterbody, Watercourse);
    }

    #[test]
    fn cherbuzy_and_collector_have_different_classes() {
        let f = MapFamily::LizaAlert;
        assert_eq!(classify(Kind::Line, 0x18, f), Watercourse);
        assert_eq!(classify(Kind::Line, 0x11508, f), Watercourse);
        assert_eq!(classify(Kind::Line, 0x28, f), Pipeline);
        assert_eq!(classify(Kind::Line, 0x11506, f), Culvert);
        assert_ne!(Pipeline.category(), Watercourse.category());
    }

    #[test]
    fn family_overrides_do_not_leak() {
        for (kind, code, standard, liza) in [
            (Kind::Line, 0x0b, Road, Railway),
            (Kind::Line, 0x1b, Ferry, Ferry),
            (Kind::Line, 0x11508, Unknown, Watercourse),
            (Kind::Point, 0x0a00, Settlement, Locality),
            (Kind::Point, 0x2c01, Poi, Address),
            (Kind::Point, 0x1150f, Unknown, MetroStation),
            (Kind::Polygon, 0x18, Poi, Terrain),
            (Kind::Polygon, 0x3e, Waterbody, Poi),
            (Kind::Polygon, 0x55, Unknown, Neighbourhood),
        ] {
            assert_eq!(classify(kind, code, MapFamily::Standard), standard);
            assert_eq!(classify(kind, code, MapFamily::LizaAlert), liza);
        }
    }

    #[test]
    fn geometry_and_transport_subclasses_matter() {
        let f = MapFamily::LizaAlert;
        assert_eq!(classify(Kind::Line, 0x10f18, f), Bridge);
        assert_eq!(classify(Kind::Polygon, 0x10f18, f), WaterFeature);
        for k in [Kind::Point, Kind::IndexedPoint] {
            assert_eq!(classify(k, 0x11601, f), RailwayStation);
            assert_eq!(classify(k, 0x2f17, f), RailwayStation);
            assert_eq!(classify(k, 0x1150f, f), MetroStation);
            assert_eq!(classify(k, 0x11017, f), MetroEntrance);
            assert_eq!(classify(k, 0x11606, f), TransitStop);
        }
        assert_eq!(classify(Kind::Line, 0x1150f, f), Unknown);
        assert_eq!(classify(Kind::Polygon, 0x11601, f), Unknown);
    }

    #[test]
    fn airport_and_related_infrastructure_have_distinct_static_classes() {
        for family in [MapFamily::Standard, MapFamily::LizaAlert] {
            for k in [Kind::Point, Kind::IndexedPoint] {
                assert_eq!(classify(k, 0x2f04, family), Airport);
            }
            assert_eq!(classify(Kind::Polygon, 0x07, family), Airport);
            assert_eq!(classify(Kind::Line, 0x27, family), Airport);
            assert_eq!(classify(Kind::Polygon, 0x04, family), Infrastructure);
            assert_eq!(classify(Kind::Polygon, 0x13, family), Building);
        }
        let f = MapFamily::LizaAlert;
        assert_eq!(classify(Kind::Line, 0x10f06, f), Airport);
        assert_eq!(classify(Kind::Line, 0x10f12, f), Infrastructure);
        assert_eq!(classify(Kind::Line, 0x10107, f), Infrastructure);
        assert_eq!(classify(Kind::Line, 0x10108, f), Infrastructure);
        assert_eq!(classify(Kind::Point, 0x11606, f), TransitStop);
        assert_eq!(classify(Kind::Point, 0x11607, f), TransitStop);
    }

    #[test]
    fn unknowns_preserve_entry_and_category_ids_roundtrip() {
        let e = Entry { name_id: 0, section_id: 0, position: Coord { lon: 0, lat: 0 },
            bounds: [0; 4], type_code: 0x1ffff, kind: Kind::Point, level: 0, bits: 24 };
        assert_eq!(e.object_class(MapFamily::LizaAlert), Unknown);
        assert_eq!(e.object_class(MapFamily::Standard).category(), Category::Other);
        assert_eq!(classify(Kind::Point, 0x11700, MapFamily::LizaAlert), Unknown);
        assert_eq!(e.type_code, 0x1ffff);
        for c in Category::ALL { assert_eq!(Category::from_id(c.id()), Some(c)); }
        assert_eq!(Category::from_id("not-a-category"), None);
    }
}
