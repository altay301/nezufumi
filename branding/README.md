# Branding

`logo.svg` is the app icon: a hand-drawn mouse, black ink with a white fill so it reads on both
light and dark panels, drawn by the author.

`tools/export-icons.sh` renders every size of `data/icons/hicolor/` and the scalable SVG from it
(needs ImageMagick with librsvg). `tools/install-desktop.sh` installs the icon and the launcher
for the current user. The tray icon and the window icon use the same icon name.
