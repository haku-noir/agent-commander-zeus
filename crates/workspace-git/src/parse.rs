use crate::{FileStatus, WorktreeInfo};

/// `git worktree list --porcelain` の出力を読む。
pub fn parse_worktree_list(output: &str) -> Vec<WorktreeInfo> {
    let mut worktrees = Vec::new();
    let mut current: Option<WorktreeInfo> = None;
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            worktrees.extend(current.take());
            current = Some(WorktreeInfo {
                path: path.to_string(),
                head: None,
                branch: None,
            });
        } else if let Some(info) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                info.head = Some(head.to_string());
            } else if let Some(branch) = line.strip_prefix("branch ") {
                info.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            }
        }
    }
    worktrees.extend(current);
    worktrees
}

/// `git status --porcelain` の出力を読む。名前の変更は、変更後のパスを採る。
pub fn parse_status(output: &str) -> Vec<FileStatus> {
    output
        .lines()
        .filter(|line| line.len() > 3)
        .map(|line| {
            let (code, rest) = line.split_at(2);
            let path = rest.trim_start();
            let path = path.rsplit_once(" -> ").map_or(path, |(_, new)| new);
            FileStatus {
                code: code.to_string(),
                path: path.trim_matches('"').to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_list() {
        let output = "worktree /repo\nHEAD 1111\nbranch refs/heads/main\n\n\
                      worktree /repo-wt/feature\nHEAD 2222\ndetached\n";
        let parsed = parse_worktree_list(output);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].branch.as_deref(), Some("main"));
        assert_eq!(parsed[1].path, "/repo-wt/feature");
        assert_eq!(parsed[1].branch, None);
    }

    #[test]
    fn status_lines() {
        let parsed = parse_status(" M src/lib.rs\n?? new.txt\nR  old.rs -> new.rs\n");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].code, " M");
        assert_eq!(parsed[0].path, "src/lib.rs");
        assert_eq!(parsed[2].path, "new.rs");
    }
}
