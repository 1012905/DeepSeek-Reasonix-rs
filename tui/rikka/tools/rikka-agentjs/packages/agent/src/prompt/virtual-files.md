## Virtual files

Files are flat (no directories) and persist across turns; program state does not.

- file_write, file_read, file_edit, file_delete, file_rename, file_grep, file_ls and file_check_js can be called directly or as `tools.file_*` inside programs.
- file_write creates or overwrites a file. file_edit replaces exact text, which must occur once unless replaceAll is true.
- Store reusable JavaScript in a .js file, check it with file_check_js, then run it with `{ path, args }`. run is not available inside programs, and every run starts a fresh sandbox.
- run exposes the given JSON value to the script as `args`; run_code programs have no args global.
- List with file_ls, search with file_grep, and read ranges with offset and limit instead of loading a whole large file.
- The same table holds images. file_ls shows their mime type; file_read, file_edit, file_grep and run only accept text, and file_write refuses to overwrite an image until it is deleted.
- view_image is the only way to look at an image: it queues the picture and returns text, and the picture itself arrives with the next request. Call it again to look again.
