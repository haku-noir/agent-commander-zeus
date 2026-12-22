use acz_provider_claude::events_of;
use acz_provider_traits::{NormalizedStreamEvent, ToolIntent};
use acz_tool_rules::{EvalContext, FileOp, ToolRequest, ToolRuleEngine, Verdict, rule};
use serde_json::json;
use std::fs;
use std::path::Path;

fn request(tool: &str, path: &str) -> ToolIntent {
    let line = json!({"type":"control_request","request_id":"r1",
        "request":{"subtype":"can_use_tool","tool_name":tool,"input":{"path":path}}});
    match events_of(&line, &mut false).pop().unwrap() {
        NormalizedStreamEvent::ApprovalRequest { intent, .. } => intent,
        event => panic!("{event:?}"),
    }
}

#[test]
fn claude_search_preserves_protected_file_and_data_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    let data = dir.path().join("app-data");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(root.join(".env"), "").unwrap();
    let db = data.join("test.sqlite3");
    fs::write(&db, "").unwrap();
    let repo = dir.path().join("dev/other");
    let private = dir.path().join("restricted/repo");
    let home = dir.path().join("profiles/fixture");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(&home).unwrap();
    let mut ctx = EvalContext::new(root)
        .with_data_root(&data)
        .with_no_push_root(&private);
    ctx.home_root = Some(home.clone());
    let check = |tool: &str, raw: &str, expected: Option<&str>| {
        let guarded = Path::new(raw).starts_with(&data);
        let (op, path) = match request(tool, raw) {
            ToolIntent::FileRead { path } if tool == "Read" => (FileOp::Read, path),
            ToolIntent::FileSearch { path } if tool != "Read" => (FileOp::Search, path),
            other => panic!("{other:?}"),
        };
        let decision = ToolRuleEngine::default().evaluate(&ctx, &ToolRequest::File { op, path });
        if let Some(rule) = expected {
            let verdict = match guarded {
                true => Verdict::Deny,
                false => Verdict::RequireApproval,
            };
            assert_eq!(decision.verdict, verdict, "{raw}");
            assert!(decision.has_rule(rule), "{decision:?}");
        } else {
            assert_eq!(decision.verdict, Verdict::Allow);
        }
    };
    check("Read", ".env", Some(rule::PROTECTED_FILE));
    check("Read", db.to_str().unwrap(), Some(rule::DATA_ACCESS));
    for tool in ["Grep", "Glob", "LS"] {
        check(tool, ".", None);
        check(tool, ".env", Some(rule::PROTECTED_FILE));
        for path in [&repo, &repo.join("src")] {
            check(tool, path.to_str().unwrap(), None);
        }
        for (path, expected) in [
            (data.as_path(), rule::DATA_ACCESS),
            (&db, rule::DATA_ACCESS),
            (dir.path(), rule::DATA_ACCESS),
            (&private, rule::NO_PUSH_SEARCH),
            (private.parent().unwrap(), rule::NO_PUSH_SEARCH),
            (&home, rule::BROAD_SEARCH),
            (&home.join(".ssh"), rule::PROTECTED_FILE),
            (&home.join(".config"), rule::PROTECTED_FILE),
        ] {
            check(tool, path.to_str().unwrap(), Some(expected));
        }
    }
}
