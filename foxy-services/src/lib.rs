//! Shared FoxyXplorer I/O and network services. No GUI dependency.

pub mod online_tiles;
pub mod update_check;
pub mod calendar;
mod grouped_list;
pub mod track_groups;
pub mod waypoint_groups;

mod grid_geometry;
pub mod grid_style;
pub mod local_kit;
#[cfg(feature = "kit-points")]
mod kit_points;

pub mod local_raster;

// The IMG pipeline is desktop-oriented and optional for lightweight clients.
#[cfg(feature = "garmin-img")]
pub mod garmin_render;
#[cfg(feature = "garmin-img")]
pub mod garmin_index;
#[cfg(feature = "garmin-img")]
mod garmin_hover;
#[cfg(feature = "garmin-img")]
mod garmin_raster;
#[cfg(feature = "garmin-img")]
mod garmin_text;
#[cfg(feature = "garmin-img")]
mod garmin_tiles;

// Copernicus DEM is optional for clients without terrain overlays.
#[cfg(feature = "dem")]
pub mod dem;
#[cfg(feature = "dem")]
pub mod track_display;

// Local Wiki WPT loading is shared; Wikimapia's online cache is optional.
pub mod wiki;
#[cfg(feature = "wikimapia")]
pub mod wikimapia;

// Production geodata I/O, including the bundled offline timezone dataset.
#[cfg(feature = "geodata")]
pub mod geodata;
#[cfg(feature = "geodata")]
pub mod timezones;
#[cfg(feature = "geodata")]
pub mod atomic_write;

// Batch parsing, conflict handling and WPT+ use the same geodata codecs.
#[cfg(feature = "geodata")]
pub mod geodata_import;
#[cfg(feature = "geodata")]
pub mod wpt_import;

#[cfg(feature = "garmin-img")]
pub mod global_search;

// Optional explicit HTTPS map-kit transfer; no UI or credential storage.
#[cfg(feature = "kit-download")]
pub mod kit_download;

// Optional shared plain FTP transport for kit retrieval and FoxyUpload.
#[cfg(feature = "ftp")]
pub mod ftp;

// Optional explicit LAN file receiver; independent of either desktop GUI.
#[cfg(feature = "foxydrop")]
pub mod foxydrop;

// FoxySync transport, file policy and desktop client, shared without a GUI dependency.
#[cfg(feature = "foxysync")]
pub mod foxysync;
