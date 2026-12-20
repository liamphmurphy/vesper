# Native host terminal

Open a local shell with the toolbar terminal button, **View → Toggle Host Terminal** or Ctrl+backslash on macOS. The terminal starts at the bottom. Hiding and reopening it returns to the last placement.

## Placement

Use the position menu in the terminal header or search for “terminal” in the command palette. Drag the dotted grip in the header to see the drop targets and a preview. Release on a side or at the bottom to dock, or in the middle to float. Holding Option keeps it floating near the edges. Escape cancels a drag.

| Position | Initial size | Resize |
| --- | --- | --- |
| Bottom | 40% of the available height | Drag the top divider |
| Left or right | 50% of the available width | Drag the inner divider |
| Floating | 78% wide and 52% tall | Drag any edge or corner |

Double-click the header grip to maximize or restore. Double-click the outer divider or choose **Reset size** to restore that position’s defaults. Left and right remember separate sizes. Floating also remembers its location. The terminal temporarily moves to the bottom when a side split would crowd the document and returns when there’s room.

## Tabs and panes

Use **+** for a new shell and the chevron to find a tab. Drag tabs to reorder them. The actions menu contains rename, pin, color, pane movement and close controls. The two split buttons move into that menu at large text sizes and narrow widths. Each tab remembers its layout and focused shell. Click a pane to focus it or drag the separator to resize it.

The Host label identifies the destination. Programs may supply the adjacent title. A manual name takes precedence, and saving an empty name restores automatic titles. The footer shows the launch directory and current grid dimensions. An outlined dot indicates new output in a background tab.

Hiding keeps the shells running in this window. Closing a live pane or tab prompts before stopping its processes. Reopening restores a layout with new shells. It cannot resume a terminated command. Closing the window or quitting ends its sessions. The desktop snapshot excludes terminal content and closed-tab history.

## Shortcuts

In **Settings → Shortcuts → Terminal shortcuts**, record or clear bindings for the four positions, toggle, cycle, focus, return to the previous pane, grow, shrink, reset and maximize. These preferences and the layout are saved with this window. Position shortcuts start unassigned. A position shortcut opens or moves the terminal, focuses it if already there, and hides it if already focused there. The general toggle always shows or hides it.

Enable **Pass shortcuts through** to send these combinations to the active shell. Tab and pane commands still work. Terminal shortcuts apply within Vesper. By default only the general toggle works outside terminal focus. Linux keeps the existing Ctrl+backslash inspector shortcut.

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

Escape cancels a drag or dismisses a terminal menu and otherwise goes to the shell. Drag to select. Use the platform copy and paste shortcuts on macOS or Ctrl+Shift+C and Ctrl+Shift+V on Linux.

## Review captures

Offscreen Metal on Apple silicon, using the Chat reference fixture and sample output printed by disposable shells. The commands shown in these images are examples. The drawer and floating desktop examples show a split tab. Side layouts and compact examples show one pane. The large-text capture uses the High Contrast palette, 175% text and reduced motion.

| View | Previous desktop | Drawer open |
| --- | --- | --- |
| Dusk, 1280 × 825 | ![Chat before the drawer](before.png) | ![Two terminal panes under Chat](after.png) |
| Light, 760 × 825 | ![Compact Chat before the drawer](before-light.png) | ![Single terminal pane under Chat](after-light.png) |

| Placement | Capture |
| --- | --- |
| Right | ![Right split beside Chat](right.png) |
| Left | ![Left split beside Chat](left.png) |
| Floating | ![Floating split over Chat](floating.png) |
| Floating, 175% text | ![Compact high contrast with 175% text](scale.png) |

## Local check

1. Put the caret in the middle of a Chat draft. Open the terminal and run a long command. Add a tab and split it.
2. Drag the grip to the right, then to the center. Pull a corner, maximize and restore. Verify the tab, focused shell and split arrangement are unchanged.
3. Dock left, resize it and narrow the window until the terminal moves to the bottom. Widen it and check that the saved left width returns.
4. Hide the terminal and type a letter. It should appear at the saved caret. Reopen the terminal and check that the first tab kept running.
5. Record a right-position shortcut. Try assigning the same keys to another action, then cancel the conflict with Escape. Test focus and hide with the right-position shortcut.
