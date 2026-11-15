//! `langid-rs` — character-trigram language identification on the apeiron table (re-exported by wirefold).
//!
//! A fixed trigram lift, a folded count model, a closed-form log-probability read. The lift is a
//! type choice and the read is closed form, which is the FACE-2 and SEED-2 pair in
//! `docs/ml-architecture-standard.md`: nothing here has a gradient.
//!
//! ```no_run
//! use langid_rs::Detector;
//! let det = Detector::load(std::path::Path::new("data/model.langid")).unwrap();
//! let mut scratch = det.scratch();
//! let lang = det.detect_in("Der Turm war 118 Meter hoch.", &mut scratch);
//! ```

pub mod lift;
pub mod model;

pub use model::{Detector, Language, Scratch};
