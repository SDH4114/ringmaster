// The right-click menu of an image in a terminal: Copy Image and Save
// Image As… (included by main.rs).

impl App {
    /// The image under the mouse: its pane and its number there.
    fn picture_under_mouse(&self) -> Option<(PaneId, u32)> {
        let w = win_ref!(self)?;
        let (id, _) = w.pane_at(self.mouse.x, self.mouse.y)?;
        let (col, row) = self.cell_in(id)?;
        let image = w.panes.get(&id)?.term.picture_at(col, row)?;
        Some((id, image))
    }

    fn picture_command(&mut self, op: menu::PictureOp, pane: PaneId, image: u32) {
        let Some(w) = win_ref!(self) else { return };
        let png = w
            .panes
            .get(&pane)
            .and_then(|p| p.term.graphics.png(image));
        let Some(png) = png else {
            self.error_toast("Image Is Gone", "the program or new output replaced it");
            return;
        };
        match op {
            menu::PictureOp::Copy => {
                if let Err(e) = os::copy_picture(&png) {
                    self.error_toast("Can't Copy Image", &e);
                }
            }
            menu::PictureOp::Save => {
                let id = w.window.id();
                let start = dirs::picture_dir()
                    .filter(|d| d.is_dir())
                    .unwrap_or_else(|| self.user.config.start_dir());
                let proxy = self.proxy.clone();
                os::choose_save(&w.window, &start, "Image.png", move |path| {
                    if let Err(e) = std::fs::write(&path, &png) {
                        let why = format!("{}: {e}", path.display());
                        let _ = proxy.send_event(UserEvent::LocalOperation(
                            id,
                            "Save Image",
                            Err(why),
                        ));
                    }
                });
            }
        }
    }
}
