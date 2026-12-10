use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{:016x}", self.0)
            }
        }
    };
}

id_type!(
    /// A project: one tree of boards.
    ProjectId
);
id_type!(
    /// A board (blackboard). Every nested board is a board of its own with its own chunk grid.
    BoardId
);
id_type!(
    /// A widget placed on a board.
    WidgetId
);
id_type!(
    /// A binary blob (image) stored next to a project.
    AssetId
);

/// Collision-resistant id generator (splitmix64 over a time-derived seed).
///
/// The caller seeds it from the clock, so ids from different sessions don't collide.
pub struct IdGen {
    state: u64,
}

impl IdGen {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0, 1)`; handy for generating test data.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn project(&mut self) -> ProjectId {
        ProjectId(self.next_u64())
    }
    pub fn board(&mut self) -> BoardId {
        BoardId(self.next_u64())
    }
    pub fn widget(&mut self) -> WidgetId {
        WidgetId(self.next_u64())
    }
    pub fn asset(&mut self) -> AssetId {
        AssetId(self.next_u64())
    }
}
