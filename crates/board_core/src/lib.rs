//! Platform-independent model of the workspace: projects, nested boards,
//! widgets, and the chunked (sharded) storage behind each board.
//!
//! Nothing in here knows about windows, GPUs or browsers, so it compiles
//! unchanged for desktop and WebAssembly and is easy to unit-test.

pub mod board;
pub mod chunk;
pub mod geom;
pub mod ids;
pub mod model;
pub mod project;
pub mod storage;
pub mod workspace;

pub use board::{Board, Camera};
pub use chunk::{ChunkCoord, ChunkInfo, PreviewRect};
pub use geom::{Rect, V2};
pub use ids::{AssetId, BoardId, IdGen, ProjectId, WidgetId};
pub use model::{MIN_WIDGET_SIZE, Rgba, Widget, WidgetKind, palette};
pub use project::{BoardLink, BoardMeta, Manifest, Project};
pub use storage::{MemoryStorage, Storage};
pub use workspace::{ProjectEntry, WorkspaceIndex};

#[cfg(test)]
mod tests {
    use super::*;

    fn note(ids: &mut IdGen, x: f64, y: f64) -> Widget {
        let rect = Rect::from_min_size(V2::new(x, y), V2::new(100.0, 100.0));
        Widget::new(
            ids.widget(),
            rect,
            WidgetKind::Note {
                text: "hi".into(),
                color: palette::NOTE_YELLOW,
            },
        )
    }

    #[test]
    fn widgets_survive_save_and_reload_chunked() {
        let mut ids = IdGen::new(1);
        let mut st = MemoryStorage::default();
        let mut p = Project::create("P", &mut ids);
        let root = p.root();
        let far = note(&mut ids, 1_000_000.0, -1_000_000.0);
        let far_id = far.id;
        {
            let b = p.board(root, &st).unwrap();
            for i in 0..50 {
                b.insert(note(&mut ids, i as f64 * 500.0, 0.0), &st);
            }
            b.insert(far, &st);
            assert!(b.indexed_chunks() > 2);
        }
        p.save(&mut st).unwrap();

        let mut p2 = Project::load(p.id(), &st).unwrap();
        let b = p2.board(root, &st).unwrap();
        assert_eq!(b.widget_count(), 51);
        assert_eq!(b.loaded_chunks(), 0, "loading a board must not load its chunks");

        // A view around the far widget only loads that one chunk.
        let view = Rect::from_center_size(V2::new(1_000_050.0, -999_950.0), V2::new(400.0, 400.0));
        let coords = b.chunks_in(&view);
        assert_eq!(coords.len(), 1);
        b.load_chunks(&coords, &st, 1);
        assert_eq!(
            b.widgets_in(&coords, &view)
                .iter()
                .map(|w| w.id)
                .collect::<Vec<_>>(),
            vec![far_id]
        );
    }

    #[test]
    fn moving_across_chunk_border_rehomes_widget() {
        let mut ids = IdGen::new(2);
        let mut st = MemoryStorage::default();
        let mut b = Board::new(ProjectId(1), BoardId(1));
        let w = note(&mut ids, 0.0, 0.0);
        let id = w.id;
        b.insert(w, &st);
        b.widget_mut(id).unwrap().rect = Rect::from_min_size(V2::new(5000.0, 5000.0), V2::new(100.0, 100.0));
        b.update_geometry(id, &st);
        b.save(&mut st).unwrap();
        assert_eq!(b.indexed_chunks(), 1, "old empty chunk is dropped from the index");
        assert_eq!(b.hit_test(V2::new(5050.0, 5050.0)), Some(id));
        assert_eq!(b.hit_test(V2::new(50.0, 50.0)), None);
    }

    #[test]
    fn widget_sticking_out_of_its_cell_is_still_found() {
        let mut ids = IdGen::new(3);
        let st = MemoryStorage::default();
        let mut b = Board::new(ProjectId(1), BoardId(1));
        // Centre in cell (0,0) but reaching far into cell (2,0).
        let rect = Rect::from_min_max(V2::new(-3000.0, 0.0), V2::new(5000.0, 100.0));
        let w = Widget::new(
            ids.widget(),
            rect,
            WidgetKind::Note {
                text: String::new(),
                color: palette::NOTE_BLUE,
            },
        );
        let id = w.id;
        b.insert(w, &st);
        assert_eq!(b.hit_test(V2::new(4900.0, 50.0)), Some(id));
    }

    #[test]
    fn nested_boards_cascade_delete_and_paths() {
        let mut ids = IdGen::new(4);
        let mut st = MemoryStorage::default();
        let mut p = Project::create("P", &mut ids);
        let r = Rect::from_min_size(V2::ZERO, V2::new(300.0, 200.0));
        let (_, a) = p.add_board_widget(p.root(), r, "A", &mut ids, &st).unwrap();
        let (_, b) = p.add_board_widget(a, r, "B", &mut ids, &st).unwrap();
        let (_, c) = p.add_board_widget(b, r, "C", &mut ids, &st).unwrap();
        p.board(c, &st).unwrap().insert(note(&mut ids, 0.0, 0.0), &st);
        p.save(&mut st).unwrap();

        assert_eq!(p.path(c), vec![p.root(), a, b, c]);
        assert!(p.is_ancestor_or_self(a, c));
        assert!(!p.is_ancestor_or_self(c, a));

        // Reload from storage, delete A from the "sidebar": B and C go too.
        let mut p = Project::load(p.id(), &st).unwrap();
        assert!(p.delete_board(a, &mut st));
        p.save(&mut st).unwrap();
        assert_eq!(p.board_count(), 1);
        assert!(
            st.map.keys().all(|k| !k.contains(&c.to_string())),
            "child data removed"
        );
        assert_eq!(p.board(p.root(), &st).unwrap().widget_count(), 0);
    }
}
