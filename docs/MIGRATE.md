# Migrating to Reasonix Studio (Rust)

Reasonix Studio (Rust) is a separate product: its install directory, application identifier and data directory are independent from upstream `Reasonix Studio`. Migration imports; it does not delete or overwrite the old data. Both products can live on one machine.

Three locations matter:

- Upstream `Reasonix Studio` / 1.x: program in the upstream's own install directory (different from this product), data in `~/.reasonix` (`%APPDATA%\reasonix` on Windows).
- `Reasonix Studio (Rust)` 0.10.0: program in `%LOCALAPPDATA%\Reasonix Studio (Rust)`, data in `~/.reasonix-rs`.
- 0.9.0 / 0.3.0 legacy: the old installer path; 0.3.0 is legacy (rollback only), and its data is the old home, `~/.reasonix`.

`0.9.0` is withdrawn, `0.3.0` is legacy (rollback only), and `0.10.0` is current. The rest of this page covers four jobs: upgrading from 0.3.0, importing from upstream, rolling back from 0.9.0, and running products side by side.

The supported upgrade chain is fixed: **0.9.0 is withdrawn** → **0.3.0 is the only manual transition build** → install 0.10.0 over it → delete the backup once the new data is confirmed usable.

## 1. Upgrade from 0.3.0 to 0.10.0

This is a **one-time manual upgrade**, not an automatic update. If you are on 0.3.0, double-click the 0.10.0 installer.

Installing 0.10.0 over 0.3.0 does not replace the old app in place: 0.10.0 installs to its own `%LOCALAPPDATA%\Reasonix Studio (Rust)` directory. Before installing, the installer backs up the old `~/.reasonix` data directory automatically, then uninstalls 0.3.0; on first launch it imports sessions and configuration from that backup into `~/.reasonix-rs`. The installer proceeds in this order:

1. Backs up the old `~/.reasonix` data directory automatically before installing.
2. Installs `Reasonix Studio 0.10.0 (Rust)` to `%LOCALAPPDATA%\Reasonix Studio (Rust)`, then uninstalls 0.3.0.
3. On first launch choose **Import from 0.3.0**; sessions and configuration go into `~/.reasonix-rs`.

Normally you do not do anything by hand. If the automatic path fails, use the manual steps: back up `~/.reasonix`, uninstall 0.3.0, install 0.10.0, then import on first launch.

The installer's automatic backup of the old data directory stays on disk. Delete it only after the import succeeds and old sessions open normally; do not delete it before the new data in `~/.reasonix-rs` is confirmed usable. The automatic flow deletes this backup once the new build starts successfully; on a manual reinstall the user decides, and should delete it only after the new build opens your sessions.

After the upgrade, later releases update in-app; 0.10.0 itself does not arrive automatically from 0.3.0.

## 2. Import from upstream Reasonix Studio

Use this when you already run upstream `Reasonix Studio` or 1.x and want the same sessions and configuration in the new product. 0.10.0 does not upgrade the upstream app in place and never writes into its data directory.

### First-run wizard (recommended)

1. Quit upstream `Reasonix Studio` and any running `reasonix` process.
2. Back up the upstream home first. On macOS / Linux run `cp -R ~/.reasonix ~/.reasonix.upstream-backup`; on Windows run `Copy-Item "$env:APPDATA\reasonix" "$env:APPDATA\reasonix.upstream-backup" -Recurse` in PowerShell.
3. Install `Reasonix Studio (Rust) 0.10.0`; it installs to `%LOCALAPPDATA%\Reasonix Studio (Rust)` and does not overwrite the upstream's own install directory.
4. On first launch choose **Import from upstream**. The wizard reads the upstream home and copies sessions, configuration and credentials into `~/.reasonix-rs`.
5. Open an old conversation to confirm it is complete. The upstream directory remains untouched.

### Command-line import

If you skip the wizard, or need this in a script, use the importer:

```bash
reasonix-rs import --from ~/.reasonix
```

On Windows, point at the roaming path instead:

```powershell
reasonix-rs import --from "$env:APPDATA\reasonix"
```

Import copies; it does not move. The source is never rewritten. New data lands in `~/.reasonix-rs`; upstream keeps reading `~/.reasonix`.

## 3. Roll back from the withdrawn 0.9.0 to 0.3.0

0.9.0 opened new sessions without an input box and failed version checks, so it has been withdrawn. It wrote a newer data schema than 0.3.0 can read, which means **0.3.0 cannot open the 0.9.0 home in place**. Follow this order:

1. Quit 0.9.0 completely; confirm no process is left in Task Manager or Activity Monitor.
2. Back up the old home, `~/.reasonix`. On macOS / Linux:
   ```bash
   cp -R ~/.reasonix ~/.reasonix.backup-090
   ```
   On Windows PowerShell:
   ```powershell
   Copy-Item "$env:APPDATA\reasonix" "$env:APPDATA\reasonix.backup-090" -Recurse
   ```
3. Make 0.3.0 start from an empty directory: rename the old one, or clear it. Renaming is safer because you can always get it back:
   ```bash
   mv ~/.reasonix ~/.reasonix.old-090
   ```
   ```powershell
   Rename-Item "$env:APPDATA\reasonix" "reasonix.old-090"
   ```
4. Install 0.3.0 from [`studio-v0.3.0`](https://github.com/1012905/DeepSeek-Reasonix-rs/releases/tag/studio-v0.3.0). It creates a clean `~/.reasonix`; do not point it at the backup.
5. Do not copy the backup back into `~/.reasonix`. 0.3.0 cannot read the 0.9.0 schema, so that only breaks the app again.
6. 0.10.0 is current; install it, then import from the backup:
   ```bash
   reasonix-rs import --from ~/.reasonix.backup-090
   ```
   On Windows:
   ```powershell
   reasonix-rs import --from "$env:APPDATA\reasonix.backup-090"
   ```
7. After the import, open an old conversation to confirm it is complete. Once the new data in `~/.reasonix-rs` is confirmed usable, delete the backup `~/.reasonix.backup-090` (`%APPDATA%\reasonix.backup-090` on Windows). Do not delete it before that confirmation.

The 0.3.0 updater will not be offered 0.10.0; moving from 0.3.0 to 0.10.0 is a one-time manual upgrade. After 0.10.0, updates happen in-app.

## 4. Run both products side by side

`Reasonix Studio (Rust)` and upstream `Reasonix Studio` can be installed and run at the same time:

- Different install directories: the upstream uses its own directory; the new product uses `%LOCALAPPDATA%\Reasonix Studio (Rust)`.
- Different data directories: upstream keeps `~/.reasonix`; the new product uses `~/.reasonix-rs`.
- Different application identity: the 0.9.0 identifier already changed, so 0.9.0 cannot be upgraded in place to 0.10.0. Reinstall, then import the data.
- Do not merge the two homes with a symlink, and do not point both products at one directory. The importer copies; the source stays read-only.
- 0.3.0 and 0.9.0 both use the old `~/.reasonix`, so those two cannot share one home. The supported 0.3.0 → 0.10.0 path uninstalls 0.3.0; only 0.10.0 and upstream `Reasonix Studio` are explicitly supported side by side.

After moving to 0.10.0, remember three locations: the program lives in `%LOCALAPPDATA%\Reasonix Studio (Rust)`, data lives in `~/.reasonix-rs`, and the command-line entry is `reasonix-rs`. The old directory `~/.reasonix` appears only during import or rollback.
