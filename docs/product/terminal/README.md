# Native terminal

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

The Host, SSH, VM or Run label identifies the destination. Programs may supply the adjacent title. A manual name takes precedence, and saving an empty name restores automatic titles. The footer shows the launch directory and current grid dimensions. An outlined dot indicates new output in a background tab.

Hiding keeps the shells running in this window. Closing a live pane or tab prompts before stopping local processes or disconnecting remote panes. Reopening restores a layout with new shells. It cannot resume a terminated command. Closing the window or quitting ends its sessions. The desktop snapshot excludes terminal content and closed-tab history.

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

## Choose a destination

Use the chevron beside **+** or press **⌘Shift+P** with the terminal focused. On Linux use **Ctrl+Shift+P**. In Settings → Shortcuts, assign **Open terminal destinations** to reach it from anywhere. Type part of a name, move with the arrow keys and press Return. Escape returns to the current shell.

- **Open folder…** remembers the selected directories for the current Space and opens the first. Choose both checkouts if they live in different directories. The picker reads Git worktree names and checked-out branches without switching branches or updating the index. **Forget** removes a remembered folder. Existing shells keep running.
- **Open in Terminal** on a Space repository filters by repository name. The Live inspector and expanded changes filter by run. Clear the filter to see all available choices. A path reported by a server or another worktree still needs to be inside a folder you chose. Missing paths stay unavailable.
- **Open selected file in editor** in the terminal menu accepts a selected path or `path:line` in a local tab. Relative paths start at the launch directory. Vesper checks the resolved file against your chosen folders and invokes VISUAL, EDITOR or vi. Common Vim, Emacs, Nano and VS Code commands receive the line number. Other editors receive the path alone. Use a wrapper for complex shell quoting.
- **New profile…** saves a name, optional shortcut, position and that position’s current dimensions. Resize first. A host profile can set an absolute shell path, resolved starting directory and startup command. The command runs in a new login shell and the pane exits when it finishes. Splitting, restarting and reopening run it again. Keep secrets out of saved commands. Use **Edit** to change or delete a profile.
- **Set up LazyVim…** asks before downloading the starter. Select **LazyVim** to run nvim with NVIM_APPNAME set to `vesper-lazyvim` for that process. Install Neovim separately. Removal moves the managed configuration to a backup beside it and preserves plugin data. Other editor settings and dotfiles stay intact.

## Remote tabs

Read the target in the tab and footer before typing. The actions menu shows the full destination. Splits start on the same target. **+** always starts a local shell.

| Destination | How to open it | After disconnect |
| --- | --- | --- |
| SSH | Type `ssh user@host` or `ssh alias` in the picker, or save an SSH profile. The system OpenSSH client handles configuration, authentication and host key checks with agent forwarding disabled. | Reconnect starts another SSH process. Verify changed host keys independently. |
| Desktop VM | Choose a running VM on the server or a named runner. Use **Save profile** to pin that machine. | Reconnect requests a new PTY on that machine. A guest with tmux can reattach its existing session. A login shell starts fresh. |
| Live run | Choose **Step into Run** and confirm access to the shared checkout. The agent continues working. Coordinate edits before changing the same file. | The lease ends with the turn. Refresh destinations before selecting a later turn. |

Remote input is discarded on disconnect. A disconnected pane keeps its local scrollback until restart or close. Changing server accounts removes service-backed panes and their reopen history. If one was active the terminal hides to protect the surviving local shell. SSH and local shells are independent of the Vesper service.

Live access requires an owner session, the chat owner, the exact active turn and an authorized connected VM runner advertising `terminal:turn-pty-v1`. Vesper checks the node connection, accepted lease, workload handle and credential while connected. The shell shares the running guest’s files and permissions. It can modify or delete work. Process-only runners, unsupported servers and expired turns provide no live shell. This uses the existing guest PTY and node tunnel. No SSH service is installed.

## CLI

The packaged Mac app adds its bundled CLI as a PATH fallback. For API commands, sign in with `vesper-tui login` and use the existing TUI profile. VESPER_TUI_CONFIG and VESPER_TUI_PROFILE select another configuration or profile. The desktop session credential stays in the desktop app.

| Command | Effect |
| --- | --- |
| `vesper workspaces` / `vesper runs` | Print recent checkout paths or live runs from the first results page as JSON lines. |
| `vesper logs RUN_ID --follow` | Stream new run events until interrupted. Omit the flag to read available events. |
| `vesper vm list` | List Desktop VM inventories by node. An empty node identifies the server. |
| `vesper chat` | Start the separately installed vesper-tui. |
| `vesper cd DIRECTORY` | Start a login shell in that directory. Exit to return to the parent shell. |
| `vesper ssh ALIAS` | Start the platform SSH client. |

## Destination review captures

Offscreen Metal with sample destinations. Compare the [original drawer](after.png) with the [destination picker](picker.png) and [profile editor](profile.png). The [compact light view](destinations-light.png) and [175% high contrast view with reduced motion](destinations-scale.png) show the scrollable list and fixed actions.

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
