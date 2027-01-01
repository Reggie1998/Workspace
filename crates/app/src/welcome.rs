//! A starter vault, written once into an empty folder.

use board_core::{IdGen, Storage, Vault};

const NOTE: &str = "# Welcome

This folder is a **vault**: plain files you can also open in Obsidian.

- Notes are `.md` files. Link them with [[Ideas]] and embed images with `![[image.png]]`.
- Boards are `.canvas` files (JSON Canvas, the same format Obsidian uses).
- Pasted and dropped images are saved in `_attachments`.

## Keys
- **Ctrl+O** find a file
- Click anywhere in a note to write there; **Ctrl+E** shows its source
- **Ctrl+T** tasks, and back
- **Alt+←/→** back and forward
- On a board: **N** card, **T** text, **G** group, **F** fit, **Esc** back out of a nested board

> [!tip] Open your own vault
> Click the vault name at the top left and pick *Open folder as vault…*
";

const IDEAS: &str = "# Ideas

- [ ] Drag this note onto a board from the sidebar
- [x] Write it down before it's gone
";

fn canvas() -> String {
    r##"{
	"nodes":[
		{"id":"a1b2c3d4e5f60001","type":"text","text":"# Start here\nDouble-click empty space to add a card.\nDrag files from the left onto the board.","x":-420,"y":-160,"width":340,"height":180,"color":"5"},
		{"id":"a1b2c3d4e5f60002","type":"file","file":"Welcome.md","x":40,"y":-260,"width":420,"height":420},
		{"id":"a1b2c3d4e5f60003","type":"file","file":"Ideas.md","x":-420,"y":100,"width":340,"height":180,"color":"4"}
	],
	"edges":[
		{"id":"a1b2c3d4e5f60004","fromNode":"a1b2c3d4e5f60001","fromSide":"right","toNode":"a1b2c3d4e5f60002","toSide":"left"}
	]
}"##
    .to_owned()
}

pub fn seed(vault: &mut Vault, storage: &mut dyn Storage, _ids: &mut IdGen) {
    let files: [(&str, String); 3] =
        [("Welcome.md", NOTE.to_owned()), ("Ideas.md", IDEAS.to_owned()), ("Welcome.canvas", canvas())];
    for (path, text) in files {
        if let Err(e) = vault.create_file(path, text.as_bytes(), storage) {
            log::warn!("could not write {path}: {e}");
        }
    }
}
