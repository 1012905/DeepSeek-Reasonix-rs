//! Keeps admitted filenames from becoming Git selection syntax (Go
//! `literal_paths.go`).

pub(crate) fn literal_pathspecs(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect()
}
