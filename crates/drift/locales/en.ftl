# Keep message IDs and variable names in sync with en.ftl.
language-name = English

## Settings

settings-language = Display language
language-selection = { settings-language }: { $language }

## Window controls

window-minimize = Minimize
window-maximize = Maximize
window-restore = Restore
window-close = Close
language-system = System default
settings-general = General
settings-appearance = Appearance
settings-tabs = Tabs
settings-shortcuts = Keyboard shortcuts
settings-history = History
settings-about = About Drift
settings-categories = Settings categories
settings-open-shortcut = Open settings
settings-edit-address = Edit address or search query
settings-search-location = Open search result location
settings-switch-tabs = Switch tabs
keyboard-back = Back
keyboard-forward = Forward
keyboard-edit = Edit file
keyboard-reload = Reload
keyboard-error = Check config.toml. { $detail }
settings-parent-folder = Go to parent folder
settings-replay-shortcut = Replay the shortcuts demo
settings-escape = Cancel editing or return to files
settings-version = Version
settings-license = License
settings-pane-widths = Tab and folder tree widths
settings-file-columns = File list columns
settings-file-name-extra-width = Extra width for automatic name column
settings-show-modified = Show date modified
settings-show-size = Show file size
column-auto-width = Restore automatic column widths
settings-restore-defaults = Restore defaults
settings-panes-restored = Restored default pane widths
settings-demo = Adding and rearranging shortcuts
settings-replay = Replay demo
settings-color-system = System
settings-color-light = Light
settings-color-dark = Dark
settings-acrylic-strength = Acrylic strength
settings-app-mode = App mode
settings-accent = Accent color
settings-windows = Windows
settings-choose-color = Choose color
settings-backdrop = Tab background
settings-backdrop-solid = Solid
settings-backdrop-acrylic = Acrylic
settings-backdrop-mica = Mica
settings-backdrop-mica-alt = Mica Alt
settings-reset-design = Restore design defaults
settings-design = Design details
settings-preview = Preview
settings-pixels = { $value } px
settings-millis = { $value } ms
settings-degrees = { $value }°
settings-tab-area = Tab area
settings-tab-tint = Windows accent tint
settings-tab-border = Tab border opacity
settings-pane-radius = Workspace and tab corner radius
settings-header-rule = Line below tab controls
settings-rows = Rows
settings-row-gap = Gap between highlighted rows
settings-row-radius = Row corner radius
settings-hint-size = Second line font size
settings-hint-overlap = Line overlap
settings-hint-opacity = Second line opacity
settings-fields = Address and search
settings-input-height = Field height
settings-input-rounding = Field roundness
settings-input-padding = Horizontal padding
settings-title-inset = Title bar horizontal margin
settings-title-margin = Title bar vertical margin
settings-drives = Drives
settings-volume-label = Show volume labels
settings-drive-space = Show used and total space in the tree
settings-gauge-opacity = Gauge fill opacity
settings-gauge-height = Gauge height
settings-gauge-width = Gauge width including borders
settings-gauge-angle = Gauge angle
settings-low-space = Low space warning (free space)
settings-dividers = Dividers
settings-divider-inset = Tree divider vertical margin
settings-hover-tint = Hover contrast
settings-hover-ms = Hover transition
settings-active-width = Pressed and drag width
settings-pressed-opacity = Pressed accent opacity
settings-drag-opacity = Drag accent opacity
settings-acrylic-hint = Higher values make the tab background more transparent. At { $zero }, the background is opaque.
settings-backdrop-unavailable = Background effects require Windows 11, version 22H2 or later, with transparency effects turned on.
settings-tab-numbers = Always show numbers on the first nine tabs
settings-tab-numbers-toggle = Always show tab numbers
settings-close-buttons = Always show close buttons
settings-read-error = Cannot read settings. Changes apply to this window only until you reload.
settings-save-conflict = Settings changed in another window. Changes in this window couldn't be saved.
settings-save-error = Couldn't save settings. Changes apply only to this window.

## History

history-empty = No folders visited yet.
history-filter = Search history
history-count = { $count ->
        [one] { $count } folder
       *[other] { $count } folders
    }
history-clear = Clear browsing history
history-confirm = Clear all
history-error = Couldn't read or save folder history.
history-now = Just now
history-minutes = { $count } min ago
history-hours = { $count } hr ago
history-yesterday = Yesterday
history-keys = Enter Open     { $reveal } Open location     { $delete } Remove from history

## Tabs

tabs-new = New tab
tabs-close = Close tab
tabs-move = Move tab
tabs-back = Back
tabs-settings = Settings
tabs-back-tooltip = Return to files  Esc
tabs-back-status = Esc  Return to files

## Cloud and sidebar

cloud-online = Online-only · downloads when opened
cloud-local = Available on this device
cloud-pinned = Always keep on this device
shortcut-reorder = Reorder
shortcut-drop = + Shortcut
shortcut-added = Added to the sidebar
shortcut-moved = Reordered shortcut
shortcut-removed = Removed from the sidebar

## Address and path

address-label = Current address
path-label = Current path
address-copy = Copy address
path-copy-full = Copy full path
address-copy-done = Address copied
path-copy-done = Path copied
address-copied = Copied the address
path-copied = Copied the path
address-invalid = Unknown Drift address.
path-required = Enter a path

## Folder view

drive-generic = Drive
drive-local = Local Disk
drive-removable = Removable Disk
drive-network = Network Drive
drive-optical = Optical Drive

column-name = Name
column-modified = Date modified
column-size = Size
file-size = { $value } { $unit ->
    [b] B
    [kb] KB
    [mb] MB
    [gb] GB
    [tb] TB
    [pb] PB
   *[eb] EB
    }
status-reading = Loading
status-read-failed = Couldn't load
status-search-keys = Enter Open     { $reveal } Open location
folder-unsupported = This location can't be opened on this system.
folder-access-denied = You don't have permission to access this folder.
folder-not-found = Couldn't find the folder.
folder-network-unavailable = Couldn't connect to the shared folder.
folder-read-error = Couldn't read the folder.
folder-filtering = Filtering…
folder-filter-empty = No items match the filter.
folder-empty = This folder is empty.
folder-reading = Reading folder…
folder-read-cancelled = Loading canceled.
tree-reading = Loading…
tree-access-denied = Access denied
tree-read-error = Couldn't read folder
retry = Try again
retry-search-pages = Reload missing results

## Search

search-global = Search everywhere
search-filter = Filter this folder
search-filter-placeholder = Filter by name in this folder
search-download = Download Everything
search-stopped = Start Everything to enable search automatically.
search-not-installed = Connect Everything to search this PC instantly.
search-unresponsive = Couldn't connect to Everything. Search will be available when it connects.
search-disabled = This build doesn't support searching everywhere.
search-checking = Checking the connection to Everything.
search-close-tooltip = Close  Esc
search-close = Close search tab
search-close-filter = Close filter
search-unavailable = Start Everything and try again.
search-disconnected = The search connection was lost. Try again.
search-timeout = The search timed out.
search-invalid = The search results changed or are invalid.
search-prompt = Enter a file or folder name to search for.
search-in-progress = Searching…
search-no-results = No results found.
search-hit-missing = Couldn't find the search result in this folder.

## Context menu

menu-refresh = Refresh
menu-new-folder = New Folder
menu-open = Open
menu-open-tab = Open in new tab
menu-reveal = Open file location
menu-unpin = Remove from sidebar
menu-pin = Add to sidebar
menu-open-with = Open with…
menu-properties = Properties
menu-unavailable = No commands available
menu-loading = Loading…
menu-loading-more = Looking for more commands…
menu-partial = Couldn't load some commands

## File commands

file-cut = Cut
file-copy = Copy
file-paste = Paste
file-copy-path = Copy path
file-rename = Rename
file-delete = Delete
file-delete-permanently = Delete permanently
file-cancel = Cancel
file-delete-location = This location can't be deleted
file-delete-busy = Wait for the current file operation to finish before deleting

## Clipboard and operation feedback

clipboard-unavailable = Couldn't access the clipboard
paste-unconfirmed = Paste skipped because the clipboard change couldn't be confirmed
cut-ready = Items will move when you paste
copy-done = Copied items to the clipboard
paste-empty = No files or folders to paste
paste-clipboard-changed = Paste skipped because the clipboard changed
delete-cancelled = Deletion canceled
delete-done = Deletion complete
folder-created = Folder created
move-cancelled = Move canceled
copy-cancelled = Copy canceled
move-done = Move complete
copy-operation-done = Copy complete

## Action and settings errors

action-invalid = The path or command is invalid.
action-not-found = Couldn't find the file or folder.
action-denied = You don't have permission to perform this action.
action-no-association = No app is associated with this file. Right-click it and choose Open with.
action-unavailable = Couldn't start the operation.
action-expired = The menu changed. Open it again.
action-disabled = This command is unavailable.
action-no-submenu = There is no submenu.
action-interrupted = The operation was interrupted.
action-failed = Couldn't perform the selected action.
shortcuts-invalid-data = The sidebar settings are invalid. The original file was kept.
shortcuts-denied = You don't have permission to access the sidebar settings.
shortcuts-conflict = The sidebar changed in another window. Changes in this window weren't saved.
shortcuts-save-failed = Couldn't save the sidebar.
shortcuts-read-failed = Couldn't read the saved sidebar.

## Messages with variables

search-tab-label = Search everywhere · { $query }
item-count = { $count ->
        [one] { $count } item
       *[other] { $count } items
    }
search-result-count = { $count ->
        [one] { $count } result
       *[other] { $count } results
    }
filtered-count = Showing { $shown } of { $total }
selected-count = { $count } selected
tree-collapse = Collapse { $folder }
tree-expand = Expand { $folder }
delete-question = { $count ->
        [one] Permanently delete { $count } item?
       *[other] Permanently delete { $count } items?
    }
delete-extra-items = { $count ->
        [one] And { $count } more item
       *[other] And { $count } more items
    }
delete-description = The selected items will be deleted without going to the Recycle Bin.{ "\u000A\u000A" }{ $detail }

rename-one = Select one item to rename
rename-busy = Wait for the current file operation to finish before renaming
rename-read-only = This name cannot be edited
rename-invalid = Invalid name. Enter a different name.

rename-extension = Change the file extension?
rename-extension-warning = The associated app may not be able to open the file after you change the extension.
rename-change = Change

rename-conflict = The original item changed or an item with this name already exists
delete-conflict = Nothing was deleted because a selected item changed
rename-denied = The item is in use or you lack permission to rename it
rename-cancelled = Rename cancelled
rename-done = Item renamed

tabs-read-error = Could not restore tabs. The saved file was left intact.
tabs-save-conflict = Tabs changed in another window. Tabs in this window will not be saved.
tabs-save-error = Could not save open tabs.

pin-favorite-failed = Added to Drift, but could not pin to File Explorer.

favorites-imported = Favorites imported

demo-middle-click = Middle-click to open a new tab

update-start-error = Could not start the update check.
update-current = Drift is up to date.
update-exit = Update ready. It will install automatically when Drift closes.
update-invalid = The release information changed or file verification failed.
update-unavailable = Check the update source and available disk space.

launch-with-keys = Open Drift with { $keys }

settings-show-shortcuts = Show keyboard shortcuts
update-check = Check for updates
update-title = Updates
update-checking = Checking for updates…
update-retry = Check again
settings-files-first = Files first
settings-folders-first = Folders first
settings-folder-order = File and folder order
favorites-title = Import favorites from File Explorer
favorites-import = Import…
favorites-pin = Also pin new shortcuts in File Explorer
favorites-pin-hint = Only applies to folders you add manually. Removing them from Drift keeps them in File Explorer.
quick-checking = Checking Quick Launch settings.
quick-error = Could not apply Quick Launch settings. Reopen Drift to check.
settings-installed-only = Available in the installed version of Drift.
quick-conflict = Another startup app is registered. Its entry was left unchanged.
quick-repair = Startup settings changed. Turning this off removes only entries made by Drift.
quick-hint = Start at sign-in and stay in the system tray after the last window closes.
quick-title = Quick Launch
launch-checking = Checking launch settings.
launch-error = Could not verify this change. Reopen General settings to check.
launch-conflict = Another app is already assigned. Its association was left unchanged.
launch-repair = Registration changed. No changes were made to the existing association.
launch-hint = Also applies to the File Explorer New Window command. If Drift is open, it comes to the front and opens a new tab.
launch-title = Open Drift

rename-input = New name

favorites-count = Import { $count }
select-all = Select all

favorites-loading = Checking pinned folders…
favorites-empty = No folders pinned in File Explorer.
favorites-failed = Could not load pinned folders. Try again later.

favorites-welcome = Welcome to Drift.
favorites-added = Added
favorites-default = Your home and Downloads folders will be added automatically.
favorites-demo = Show a guided demo
favorites-skip = Skip
favorites-preview = Watch demo
favorites-confirm = OK

terminal-open = Open terminal in current folder
settings-app-scale = App scale
settings-tree-paths = Show folder paths in the tree
