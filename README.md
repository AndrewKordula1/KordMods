# KordMods

A Modrinth mod and shaderpack manager for Minecraft, in Rust and GTK 4.

KordMods owns two folders: mods and shaderpacks. Installed files are
identified by their SHA-1 hash through Modrinth, never by guessing
from filenames, so each mod and shaderpack shows its real name, icon,
current version, and whether a build exists for the Minecraft version
and loader you are targeting.

![KordMods showing the installed mods list](screenshot.png)

- See at a glance which mods and shaderpacks can update and which are
  blocking a switch
- Update one, all of them, or "Switch When Ready" — everything, but
  only once every known mod and shaderpack has a build for the target
- Downloads are hash-verified before they land; a bad download never
  replaces a working file
- Search Modrinth filtered to your target — a Mods / Shaderpacks
  switch picks the kind; mods filter by loader, shaderpacks by game
  version, since their builds tag Iris/OptiFine-style loaders instead
- Install with required dependencies included; shaderpacks land in
  the shaderpacks folder next to your mods folder
- Descriptions and changelogs, enable/disable switches — for a
  shaderpack, disabling renames it so Iris no longer lists it
- Uninstall from any row — the file goes to the system trash, never
  straight to deletion, with a warning if other installed mods
  require it. Config files and shared libraries are left alone

No account or API key is needed. Launching Minecraft, Java and loaders
stay with your launcher. Anything that is not on Modrinth shows as
unknown and is never updated or replaced — that includes shaderpacks
in folder form, which have no single file to hash.

## Build

    cargo build --release
    ./install.sh

Requires GTK 4 and libadwaita development files.

GPL-3.0-or-later. Not affiliated with Mojang, Microsoft, or Modrinth.
