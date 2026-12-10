//! Platform-independent model of the workspace: a vault of notes, boards and
//! images, boards held as chunked (sharded) widget grids, and the JSON Canvas
//! files they are stored in.
//!
//! Nothing in here knows about windows, GPUs or browsers, so it compiles
//! unchanged for desktop and WebAssembly and is easy to unit-test.

pub mod board;
pub mod bookmarks;
pub mod canvas_file;
pub mod chunk;
pub mod geom;
pub mod ids;
pub mod links;
pub mod model;
pub mod storage;
pub mod vault;

pub use board::{Board, Camera};
pub use chunk::{ChunkCoord, ChunkInfo, PreviewRect};
pub use geom::{Rect, V2};
pub use ids::{BoardId, IdGen, WidgetId};
pub use model::{Edge, MIN_WIDGET_SIZE, Rgba, Side, Widget, WidgetKind, canvas_color, palette};
pub use storage::{MemoryStorage, Storage};
pub use vault::{FileKind, Vault};

#[cfg(test)]
mod tests {
    use super::*;

    fn card(ids: &mut IdGen, x: f64, y: f64) -> Widget {
        let rect = Rect::from_min_size(V2::new(x, y), V2::new(100.0, 100.0));
        let node = ids.canvas_id();
        Widget::new(ids.widget(), node, rect, WidgetKind::Card { text: "hi".into() })
    }

    #[test]
    fn widgets_move_between_chunks() {
        let mut ids = IdGen::new(2);
        let mut b = Board::new(BoardId(1), "A.canvas".into());
        let id = b.insert(card(&mut ids, 10.0, 10.0));
        assert_eq!(b.chunk_count(), 1);
        b.widget_mut(id).unwrap().rect = Rect::from_min_size(V2::new(5000.0, 5000.0), V2::new(100.0, 100.0));
        b.update_geometry(id);
        assert_eq!(b.chunk_count(), 1, "old chunk emptied and dropped");
        let probe = Rect::from_min_size(V2::new(4900.0, 4900.0), V2::new(400.0, 400.0));
        assert_eq!(b.widgets_in(&b.chunks_in(&probe), &probe).len(), 1);
        assert_eq!(b.hit_test(V2::new(5050.0, 5050.0)), Some(id));
    }

    #[test]
    fn overhanging_widget_is_found_from_a_neighbouring_cell() {
        let mut ids = IdGen::new(3);
        let mut b = Board::new(BoardId(1), "A.canvas".into());
        let node = ids.canvas_id();
        let big = Widget::new(
            ids.widget(),
            node,
            Rect::from_min_size(V2::new(1500.0, 0.0), V2::new(1200.0, 100.0)),
            WidgetKind::Card { text: String::new() },
        );
        let id = b.insert(big);
        b.refresh_summaries();
        assert_eq!(b.hit_test(V2::new(2600.0, 50.0)), Some(id));
    }

    #[test]
    fn groups_never_cover_what_is_inside_them() {
        let mut ids = IdGen::new(4);
        let mut b = Board::new(BoardId(1), "A.canvas".into());
        let inner = b.insert(card(&mut ids, 50.0, 50.0));
        let node = ids.canvas_id();
        let group = b.insert(Widget::new(
            ids.widget(),
            node,
            Rect::from_min_size(V2::ZERO, V2::new(400.0, 400.0)),
            WidgetKind::Group { label: "G".into() },
        ));
        assert_eq!(b.hit_test(V2::new(60.0, 60.0)), Some(inner));
        assert_eq!(b.hit_test(V2::new(300.0, 300.0)), Some(group));
        assert_eq!(b.widgets_inside(&b.widget(group).unwrap().rect.clone(), group), vec![inner]);
    }

    /// Round-trip every board of a real vault: `WORKSPACE_TEST_VAULT=<folder> cargo test -p board_core real_vault -- --nocapture`
    #[test]
    fn real_vault_boards_round_trip() {
        let Some(dir) = std::env::var_os("WORKSPACE_TEST_VAULT") else { return };
        let dir = std::path::PathBuf::from(dir);
        let mut checked = 0;
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "canvas") {
                    let bytes = std::fs::read(&p).unwrap();
                    let b = canvas_file::parse(&bytes, BoardId(1), p.display().to_string(), &mut IdGen::new(1)).unwrap();
                    let out = canvas_file::serialize(&b);
                    assert!(out == bytes, "{} does not round-trip", p.display());
                    println!("ok {} ({} nodes, {} edges)", p.display(), b.widget_count(), b.edges().len());
                    checked += 1;
                }
            }
        }
        println!("{checked} boards round-trip exactly");
    }
}
