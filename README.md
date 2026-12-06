# tackmd

tackmd is a native Windows sticky-note app written in Rust. It uses Win32 and GDI, stores each note as a UTF-8 Markdown file, and shares its drawing resources across note windows.

## Run

Build on Windows with the Rust MSVC toolchain.

```powershell
cargo build --release
.\target\release\tackmd.exe
```

Open the tray menu to create a note, show or hide notes, or change settings. Press `Ctrl+Alt+N` to open the note manager. Use the title-bar pin button to switch window modes and the note’s context menu to change its color. Click into a line to edit its Markdown. Click a rendered checkbox to toggle it, and use `Ctrl+Click` to open a link while editing.

## Organize with tags

Select a note in the manager and choose **Edit tags**. Enter tags separated by spaces or commas. A note can have several tags, and tags are case-insensitive. Use the left-hand list to see all notes, untagged notes, or notes with a particular tag. Combine title words and tags in the search field, for example `sprint #work #urgent`. A note created while a tag is selected inherits that tag.

Tags and note state are stored in Markdown frontmatter, for example `tags: #work #urgent`. You can also edit that frontmatter in an external Markdown editor. Clearing the tags removes the field.

Notes default to `Documents\tackmd`. Settings can change the storage location. tackmd reads `.md` files directly in that location. To bring a note from an older subdirectory into the manager, move its Markdown file into the storage location and keep any referenced images alongside it at the paths used by the note. Window positions, pin modes, colors, opacity, and visibility are stored in each note’s Markdown frontmatter. Pasted images are saved in `.assets` next to the notes. If an external editor changes a file while the note has unsaved edits, tackmd saves the local edits as a separate Markdown file.

## Measure memory

Run the release executable from an interactive Windows session. Each command opens 20 windows, samples the process after 3.5 seconds, writes the report, and exits. Use `private_working_set_bytes` for the memory gates. The report also records total working set, private commit, and the resident thumbnail count and size.

```powershell
$exe = (Resolve-Path .\target\release\tackmd.exe).Path
foreach ($workload in 'blank', 'populated', 'images') {
    $report = Join-Path $env:TEMP "tackmd-$workload.txt"
    Start-Process -FilePath $exe -ArgumentList "--memory-$workload", "`"$report`"" -WindowStyle Hidden -Wait
    Get-Content -LiteralPath $report
}
```

The populated workload uses roughly 5 KB of Markdown per note. The image workload adds 15 distinct local images to the populated notes. The thumbnail cache is capped at 384 KiB. Each paint uses a shared scratch bitmap when the dirty rectangle fits the allocation limit.
