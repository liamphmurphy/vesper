# Native host terminal

This draft adds a local shell to the desktop window. The toolbar terminal button and the View menu open a bottom drawer. It starts at 40% of the workspace height. Drag the grip above the tabs to resize it. Maximize fills the central workspace. The sidebar and inspector stay in place.

Use **+** for a new shell and the chevron to find a tab. Drag tabs to reorder them. The actions menu contains rename, pin, color, pane movement and close controls. The two split buttons move into that menu at large text sizes and narrow widths. Each tab remembers its layout and focused shell. Click a pane to focus it or drag the separator to resize it.

The Host label identifies the destination. Programs may supply the adjacent title. A manual name takes precedence, and saving an empty name restores automatic titles. The footer shows the launch directory and current grid dimensions. An outlined dot indicates new output in a background tab.

Hiding keeps the shells running in this window. Closing a live pane or tab prompts before stopping its processes. Reopening restores a layout with new shells. It cannot resume a terminated command. Closing the window or quitting ends its sessions. The desktop snapshot excludes terminal content and closed-tab history.

## Shortcuts

Only the toggle is global. Linux keeps the existing Ctrl+backslash inspector shortcut.

| Action | macOS | Linux |
| --- | --- | --- |
| Show or hide | Ctrl+backslash | Ctrl+Alt+backslash |
| Send literal Ctrl+backslash | Ctrl+Option+backslash | Ctrl+backslash |
| New tab | ⌘T | Ctrl+Shift+T |
| Close tab | ⌘W | Ctrl+Shift+W |
| Close focused pane | ⌘Option+W | Ctrl+Shift+Alt+W |
| Next or previous tab | Ctrl+Tab or Ctrl+Shift+Tab | Same |
| Select tab 1–9 | ⌘1–9 | Ctrl+Shift+1–9 |
| Rename tab | ⌘Shift+R | Ctrl+Shift+R |
| Find tab | ⌘Shift+P | Ctrl+Shift+P |
| Reopen closed tab | ⌘Shift+T | Ctrl+Shift+Alt+T |
| Split right or down | ⌘D or ⌘Shift+D | Ctrl+Shift+D or Ctrl+Shift+Alt+D |
| Previous or next pane | ⌘[ or ⌘] | Ctrl+Shift+[ or Ctrl+Shift+] |
| Maximize or restore | ⌘Shift+Enter | Ctrl+Shift+Enter |

Escape dismisses terminal menus and otherwise goes to the shell. Drag to select. Use the platform copy and paste shortcuts on macOS or Ctrl+Shift+C and Ctrl+Shift+V on Linux.

## Review captures

Offscreen Metal on Apple silicon, using the Chat reference fixture and sample output printed by disposable shells. The commands shown in these images are examples. The active tab in the desktop view contains two independent shells. At compact width it contains one. The large-text capture uses the High Contrast palette, 175% text and reduced motion.

| View | Previous desktop | Drawer open |
| --- | --- | --- |
| Dusk, 1280 × 825 | ![Chat before the drawer](before.png) | ![Two terminal panes under Chat](after.png) |
| Light, 760 × 825 | ![Compact Chat before the drawer](before-light.png) | ![Single terminal pane under Chat](after-light.png) |

![Compact high contrast with 175% text](scale.png)
