//! 公開と課金の見分け（docs/DETAIL.md 10章）。
//!
//! 名前と引数だけを見る。読むだけと分かる操作のほかは、書き込みとみなす。ここで見つけたものは、
//! どの承認モードでも確認する。

use crate::rule;

/// 見つけた規則と、その説明。説明には、引数の値を入れない（鍵が入っていることがある）。
pub(crate) type Found = (&'static str, String);

/// 公開の操作を持つ、パッケージの道具。
const PACKAGE: &str = "npm pnpm yarn bun cargo docker podman buildah gem twine uv poetry pdm hatch flit maturin \
    vsce ovsx lerna changeset jsr deno nuget pod mix oras crane anaconda hf huggingface-cli mvn \
    mvnw gradle gradlew composer expo dotnet swift conda rattler-build rye pixi sbt mill lein \
    cabal stack opam luarocks dart flutter nimble conan wasmer wapm wasm-pack snapcraft \
    charmcraft ansible-galaxy nx rush web-ext dvc jf jfrog xcrun altool setup.py";

/// 動かすこと自体が公開になる道具。
const RELEASE: &str = "semantic-release release-it np goreleaser surge";

const CLOUD: &str = "aws gcloud gsutil az azcopy kubectl helm eksctl terraform tofu pulumi cdk sam serverless \
    vercel netlify firebase heroku fly flyctl wrangler railway doctl gh glab hub supabase stripe \
    eas rclone s3cmd ngrok cloudflared now sst amplify oci ibmcloud aliyun linode-cli hcloud scw \
    openstack nomad oc argocd skaffold okteto chalice zappa modal deployctl convex turso neonctl \
    pscale appwrite clasp shopify sf sfdx twilio sentry-cli codecov datadog-ci terragrunt cdktf \
    packer bq ossutil b2 skopeo kaggle wandb replicate openai tailscale localtunnel vault op bw \
    doppler";

const PUBLISH_VERBS: &str = "publish push upload yank unpublish deprecate dist-tag hex.publish deploy release \
    release:perform uploadarchives";

const AUTH_VERBS: &str = "login logout adduser token owner access signin signout";

/// これが先に来れば、後ろの `publish` などは、台本やパッケージの名前。
const LOCAL_VERBS: &str = "run run-script exec x dlx test t start stop restart install i ci add remove rm rmi uninstall \
    update up down upgrade ls list outdated audit view info show search init new create link \
    pack package prune rebuild config cache version why help build b check c clippy fmt doc tree \
    metadata bench nextest fix clean fetch vendor pull ps images logs inspect cp tag save load \
    network volume system kill wait sync lock pip venv tool python env shell develop lint \
    compile verify task download sdist bdist_wheel doctor analyze export";

/// クラウドのCLIの、読むだけの操作。
const READ_VERBS: &str = "list ls describe show get view status diff checks logs log tail top explain search info \
    version help whoami about inspect read stat du cat wait watch validate fmt plan preview \
    output graph providers template lint history synth can-i cluster-info api-resources \
    api-versions get-contexts current-context get-value tree size check lsd lsf lsl lsjson \
    md5sum sha1sum completion download";

/// 群の名前を挟まずに使い、手元だけで働く操作。
const LOCAL_STEPS: &str = "terraform:init tofu:init terragrunt:init sam:init cdk:init serverless:init vercel:dev \
    vercel:build netlify:dev netlify:build wrangler:dev sam:build now:dev tailscale:ip \
    tailscale:ping tailscale:netcheck";

/// 文章の中では、ふつうの言葉と見分けられない名前。
const PLAIN_WORDS: &str = "http https ssh ftp telnet now modal stack surge hub pod mix crane mill flutter dart swift \
    convex expo vault conan";

/// 文章の中で見つけたときに、書き込みとみなす操作。
const WRITE_VERBS: &str = "create delete deploy apply publish push upload merge edit close comment destroy run up cp mv \
    rm sync scale patch replace install upgrade rollback set put send start release ready review \
    submit";

/// クラウドのCLIで、値を取る引数。
const CLOUD_VALUES: &str = "-R --repo --profile --region --output -o --project -n --namespace --context --kubeconfig \
    --account --format --subscription -g --resource-group --query --endpoint-url --scope --cwd \
    -a --app -c --config --stack";

/// 空白で区切った一覧に、その語があるか。
pub(crate) fn listed(list: &str, word: &str) -> bool {
    list.split(' ').any(|known| known == word)
}

/// 名前を、場所、拡張子、版（`@1.2`）を落として小文字にする。
pub(crate) fn name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let base = base
        .split_once('@')
        .map_or(base, |(head, _)| if head.is_empty() { base } else { head });
    let lower = base.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1", ".com"] {
        if let Some(stripped) = lower.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    lower
}

/// 文章の中の語の、名前。`alias.p=npm` は、右側を見る。
pub(crate) fn named(word: &str) -> String {
    name(word.rsplit('=').next().unwrap_or(word))
}

pub(crate) fn is_outward(program: &str) -> bool {
    [PACKAGE, RELEASE, CLOUD]
        .iter()
        .any(|list| listed(list, program))
        || is_sender(program)
}

pub(crate) fn is_sender(program: &str) -> bool {
    listed(
        "curl wget http https xh invoke-webrequest iwr invoke-restmethod irm send-mailmessage \
         sendmail msmtp mutt ssh scp sftp rsync ftp telnet nc ncat netcat",
        program,
    )
}

/// シェルが実行のときに値を作る語か。
fn computed(arg: &str) -> bool {
    arg.contains(['$', '`']) || arg.matches('%').count() >= 2
}

/// 一つのコマンドが、公開か課金に当たるか。`more` は、引数の続きが実行のときに作られること。
pub(crate) fn classify(program: &str, args: &[&str], more: bool) -> Option<Found> {
    if listed(PACKAGE, program) {
        package(program, args, more)
    } else if listed(RELEASE, program) {
        let harmless = |a: &&str| {
            matches!(
                *a,
                "--dry-run"
                    | "-d"
                    | "--snapshot"
                    | "--version"
                    | "--help"
                    | "-h"
                    | "build"
                    | "check"
            )
        };
        (!args.iter().any(harmless))
            .then(|| (rule::PACKAGE_PUBLISH, format!("外部への公開: {program}")))
    } else if listed(CLOUD, program) {
        if shows_secret(program, args) {
            let what = format!("鍵を画面に出す操作: {program}");
            return Some((rule::SECRET_READ, what));
        }
        (!cloud_reads(program, args, more)).then(|| {
            let what = format!("クラウド・外部サービスのCLIによる書き込み: {program}");
            (rule::CLOUD_CLI, what)
        })
    } else {
        send(program, args, more)
    }
}

fn package(program: &str, args: &[&str], more: bool) -> Option<Found> {
    let publish = |verb: &str| {
        Some((
            rule::PACKAGE_PUBLISH,
            format!("外部への公開: {program} {verb}"),
        ))
    };
    let lower: Vec<String> = args.iter().map(|a| a.to_ascii_lowercase()).collect();
    let pushes =
        |a: &String| a == "--push" || a.contains("type=registry") || a.contains("push=true");
    if matches!(program, "docker" | "podman" | "buildah") && lower.iter().any(pushes) {
        return publish("--push");
    }
    let has = |word: &str| lower.iter().any(|a| a.contains(word));
    match program {
        // `dotnet publish` は、送り先の指定がなければ、手元に書くだけ。
        "dotnet" => {
            let nuget = has("nuget") && lower.iter().any(|a| a == "push" || a == "delete");
            let sent = nuget
                || ["publishprofile", "containerregistry"]
                    .iter()
                    .any(|w| has(w));
            return sent.then(|| publish("")).flatten();
        }
        "expo" if ["publish", "upload:", "build:"].iter().any(|w| has(w)) => return publish(""),
        "xcrun" | "altool" => {
            let sent = has("--upload") || lower.iter().any(|a| a == "submit");
            return sent.then(|| publish("")).flatten();
        }
        _ => {}
    }
    let java = listed("mvn mvnw gradle gradlew sbt mill lein", program);
    for arg in lower.iter().filter(|a| !a.starts_with('-')) {
        // `:app:publish` は、gradle の書き方。
        let verb = arg.rsplit(':').next().unwrap_or(arg);
        if java {
            let local = verb.contains("local");
            // コンテナの像を、そのまま送る。
            if verb == "jib" || arg.ends_with("jib:build") {
                return publish("jib");
            }
            if listed(PUBLISH_VERBS, arg.as_str()) || (verb.starts_with("publish") && !local) {
                return publish("");
            }
            continue;
        }
        if program == "deno" && matches!(arg.as_str(), "task" | "run" | "test") {
            return None;
        }
        if listed(LOCAL_VERBS, arg.as_str()) && !(program == "pod" && arg == "trunk") {
            return None;
        }
        // `deploy` と `release` は、道具によって手元だけの意味になる。
        let known = match arg.as_str() {
            "deploy" => matches!(program, "lerna" | "deno"),
            "release" => matches!(program, "cargo" | "lerna" | "nx" | "snapcraft"),
            verb => listed(PUBLISH_VERBS, verb),
        };
        if known {
            return publish(arg);
        }
        if listed(AUTH_VERBS, arg.as_str()) {
            return Some((
                rule::AUTH_CHANGE,
                format!("認証・権限の変更: {program} {arg}"),
            ));
        }
        if computed(arg) {
            return publish("（操作が変数で決まる）");
        }
    }
    if more && !java {
        publish("（操作が実行のときに決まる）")
    } else {
        None
    }
}

/// 引数のうち、旗とその値を除いた言葉。
fn cloud_words(args: &[&str]) -> Vec<String> {
    let mut words = Vec::new();
    let mut skip = false;
    for arg in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        if arg.starts_with('-') {
            skip = listed(CLOUD_VALUES, arg);
        } else {
            words.push(arg.to_ascii_lowercase());
        }
    }
    words
}

/// 鍵、合言葉、札を、画面に出すか。出たものは、会話に残る。
fn shows_secret(program: &str, args: &[&str]) -> bool {
    let words = cloud_words(args);
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let any = |list: &str| words.iter().any(|w| listed(list, w));
    let flag = |name: &str| args.iter().any(|a| a.starts_with(name));
    match program {
        "aws" => {
            let op = word(1);
            let named = ["token", "password", "credentials", "secret-value"];
            (op.starts_with("get-") || op.starts_with("batch-get-") || op.starts_with("export-"))
                && named.iter().any(|part| op.contains(part))
                || flag("--with-decryption")
                || op == "decrypt"
        }
        "kubectl" | "oc" => {
            let secret = |w: &String| {
                w.split(['/', ',', '.'])
                    .any(|part| matches!(part, "secret" | "secrets"))
            };
            matches!(word(0), "get" | "describe") && words.iter().any(secret)
                || word(0) == "config" && flag("--raw")
                || any("token")
        }
        "gcloud" => {
            words.iter().any(|w| w.starts_with("print-")) || word(0) == "secrets" && any("access")
        }
        "az" => {
            let read = any("show download list get");
            any("get-access-token") || read && any("secret credential keys connection-string")
        }
        "gh" | "glab" => word(0) == "auth" && word(1) == "token",
        "heroku" => word(0) == "config" || word(0) == "config:get",
        "rclone" => word(0) == "config" && any("show dump"),
        "vault" | "op" | "bw" => any("get read show item export"),
        "doppler" => word(0) == "secrets",
        _ => false,
    }
}

/// クラウドのCLIの操作が、読むだけと分かるか。分からなければ、書き込みとみなす。
fn cloud_reads(program: &str, args: &[&str], more: bool) -> bool {
    let words = cloud_words(args);
    let flag = |names: &[&str]| {
        args.iter().any(|a| {
            names
                .iter()
                .any(|n| a == n || a.strip_prefix(n).is_some_and(|rest| rest.starts_with('=')))
        })
    };
    let Some(first) = words.first().map(String::as_str) else {
        // `vercel` と `vercel --prod` は、言葉がなくても公開する。
        let about = |a: &&str| matches!(*a, "--version" | "-v" | "-V" | "--help" | "-h");
        return !more && !args.is_empty() && args.iter().all(about);
    };
    if flag(&["--help"]) || args.last() == Some(&"-h") || first == "help" {
        return true;
    }
    let second = words.get(1).map(String::as_str);
    let last = words.last().map_or("", String::as_str);
    let remote = |place: &str| {
        // `C:` のような一文字は、手元のドライブ。
        place.contains("://") || place.find(':').is_some_and(|at| at > 1)
    };
    if listed(LOCAL_STEPS, &format!("{program}:{first}")) {
        return !flag(&["--remote"]);
    }
    let reads = |word: &str| listed(READ_VERBS, word);
    match program {
        "gh" | "glab" if first == "api" => {
            let sends = [
                "-f",
                "-F",
                "--field",
                "--raw-field",
                "--input",
                "-X",
                "--method",
                "-d",
                "--form",
            ];
            let attached = |a: &&str| {
                ["-X", "-f", "-F"]
                    .iter()
                    .any(|n| a.starts_with(n) && !a.starts_with("--") && a.len() > 2)
            };
            second != Some("graphql") && !flag(&sends) && !args.iter().any(attached)
        }
        "gh" | "glab" | "hub" => {
            // `gh pr view` のように、群の名前の次が操作。
            matches!(first, "status" | "search" | "version")
                || second.is_some_and(|op| reads(op) || matches!(op, "clone" | "checkout"))
        }
        "aws" => {
            let Some(op) = second else {
                return false;
            };
            if first == "s3" && matches!(op, "cp" | "sync") {
                return words.len() == 4 && !remote(last) && !flag(&["--delete"]);
            }
            ["describe-", "list-", "get-", "head-", "lookup-", "filter-"]
                .iter()
                .any(|p| op.starts_with(p))
                || matches!(op, "ls" | "wait" | "tail" | "help")
        }
        "gsutil" | "rclone" | "azcopy" | "s3cmd" | "ossutil"
            if matches!(first, "cp" | "copy" | "copyto" | "sync" | "get" | "rsync") =>
        {
            words.len() >= 3 && !remote(last) && !computed(last)
        }
        "terraform" | "tofu" if matches!(first, "state" | "workspace") => {
            second.is_some_and(|op| matches!(op, "list" | "show" | "select" | "pull"))
        }
        "kubectl" | "oc" => match first {
            "rollout" | "config" | "auth" => second.is_some_and(reads),
            _ => reads(first),
        },
        "eas" if first == "build" => flag(&["--local"]),
        _ => {
            // 群の名前は飛ばし、初めに出た操作で決める。奥まで探すと、対象の名前を操作と取り違える。
            let depth = if matches!(program, "gcloud" | "az") {
                5
            } else {
                3
            };
            for word in words.iter().take(depth) {
                if let Some((_, op)) = word.split_once(':') {
                    return reads(op);
                }
                if reads(word) {
                    return true;
                }
                // `gcloud run services list` の `run` は、群の名前。
                let group = word == "run" && program == "gcloud";
                if (listed(WRITE_VERBS, word) || computed(word)) && !group {
                    return false;
                }
            }
            false
        }
    }
}

/// このPCの中を指す送り先か。
pub(crate) fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // `http://localhost@example.com` の相手は、`@` の後ろ。
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(v6) = host.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    let host = host.to_ascii_lowercase();
    let v4 = host.split('.').collect::<Vec<_>>();
    matches!(host.as_str(), "localhost" | "::1")
        || (v4.len() == 4 && v4[0] == "127" && v4.iter().all(|part| part.parse::<u8>().is_ok()))
}

fn reads(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS"
    )
}

/// このPC以外への書き込みの送信。
fn send(program: &str, args: &[&str], more: bool) -> Option<Found> {
    let sent = || {
        Some((
            rule::NETWORK_SEND,
            format!("外部への送信（公開か課金の可能性がある）: {program}"),
        ))
    };
    let lower: Vec<String> = args.iter().map(|a| a.to_ascii_lowercase()).collect();
    let short_of = |arg: &str, full: &str, min: usize| arg.len() >= min && full.starts_with(arg);
    match program {
        "curl" => curl(args, more).then(sent)?,
        "wget" => {
            let sends = args.iter().enumerate().any(|(i, arg)| {
                arg.starts_with("--post-")
                    || arg.starts_with("--body-")
                    || arg.strip_prefix("--method").is_some_and(|rest| {
                        let next = args.get(i + 1).copied().unwrap_or("");
                        !reads(rest.strip_prefix('=').unwrap_or(next))
                    })
            });
            (sends && !all_loopback(args)).then(sent)?
        }
        "invoke-webrequest" | "iwr" | "invoke-restmethod" | "irm" => {
            let sends = lower.iter().enumerate().any(|(i, arg)| {
                let (arg, value) = arg
                    .split_once(':')
                    .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
                let next = value.or(lower.get(i + 1).map(String::as_str)).unwrap_or("");
                arg.starts_with('-')
                    && (short_of(arg, "-body", 2)
                        || short_of(arg, "-infile", 3)
                        || short_of(arg, "-form", 3)
                        || (short_of(arg, "-method", 3) && !reads(next))
                        || (short_of(arg, "-custommethod", 3) && !reads(next)))
            }) || args.iter().any(|a| a.starts_with('@'));
            (sends && !all_loopback(args)).then(sent)?
        }
        "http" | "https" | "xh" => {
            let method = args.iter().find(|a| !a.starts_with('-'));
            let item = |a: &&str| {
                !a.starts_with('-')
                    && !a.contains("://")
                    && !a.contains("==")
                    && (a.contains('=') || a.contains('@'))
            };
            let verb = method.is_some_and(|m| {
                m.len() > 2 && m.bytes().all(|c| c.is_ascii_uppercase()) && !reads(m)
            });
            let local = args.iter().any(|a| is_loopback(a) || a.starts_with(':'));
            ((verb || args.iter().any(item)) && !local).then(sent)?
        }
        "send-mailmessage" | "sendmail" | "msmtp" | "mutt" => sent(),
        "scp" | "rsync" => {
            let places: Vec<&str> = args
                .iter()
                .copied()
                .filter(|a| !a.starts_with('-'))
                .collect();
            let far = |place: &str| {
                place.contains("://") || place.find(':').is_some_and(|at| at > 1) || computed(place)
            };
            let uploads = more || places.last().is_none_or(|last| far(last));
            uploads.then(|| {
                let what = format!("外部のホストへの書き込み: {program}");
                (rule::REMOTE_ACCESS, what)
            })
        }
        "ssh" | "sftp" | "ftp" | "telnet" | "nc" | "ncat" | "netcat" => {
            let local = args.iter().any(|a| is_loopback(a)) && program != "ssh";
            let asks_version = args == ["-V"];
            (!local && !asks_version).then(|| {
                let what = format!("外部のホストへの接続: {program}");
                (rule::REMOTE_ACCESS, what)
            })
        }
        _ => None,
    }
}

/// 送り先が一つ以上あり、全部がこのPCの中か。
fn all_loopback(args: &[&str]) -> bool {
    let mut found = false;
    let mut value = false;
    for arg in args {
        let after_flag = std::mem::take(&mut value);
        if arg.contains("://") || is_loopback(arg) {
            if !is_loopback(arg) {
                return false;
            }
            found = true;
        } else if arg.starts_with('-') {
            value = !arg.contains('=');
        } else if !after_flag {
            return false;
        }
    }
    found
}

/// curl が、このPC以外へ書き込むか。
fn curl(args: &[&str], more: bool) -> bool {
    const VALUES: &str = "AbcCDeEFhHKmoPQrtTuUwxXyYzd";
    const LONG_VALUES: &[&str] = &[
        "header",
        "output",
        "user-agent",
        "referer",
        "cookie",
        "cookie-jar",
        "max-time",
        "connect-timeout",
        "retry",
        "retry-delay",
        "user",
        "write-out",
        "cacert",
        "cert",
        "key",
        "range",
        "output-dir",
        "max-redirs",
        "limit-rate",
    ];
    let (mut sends, mut get, mut hidden) = (false, false, more);
    let mut places = Vec::new();
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = long
                .split_once('=')
                .map_or((long, None), |(name, value)| (name, Some(value)));
            let body = name.starts_with("data")
                || name.starts_with("form")
                || matches!(name, "json" | "upload-file" | "mail-from" | "mail-rcpt");
            sends |= body;
            get |= name == "get";
            // 送り先を替えるもの。
            hidden |= matches!(name, "proxy" | "connect-to" | "resolve" | "preproxy")
                || name.starts_with("socks");
            let takes = body || LONG_VALUES.contains(&name);
            match name {
                "request" => {
                    sends |= !reads(attached.or_else(|| iter.next()).unwrap_or(""));
                }
                "url" => places.extend(attached.or_else(|| iter.next())),
                _ if takes && attached.is_none() => {
                    iter.next();
                }
                _ => {}
            }
        } else if let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.is_empty()) {
            for (at, letter) in cluster.char_indices() {
                get |= letter == 'G';
                if !VALUES.contains(letter) {
                    continue;
                }
                let rest = &cluster[at + letter.len_utf8()..];
                let value = if rest.is_empty() {
                    iter.next().unwrap_or("")
                } else {
                    rest
                };
                sends |= matches!(letter, 'd' | 'F' | 'T') || (letter == 'X' && !reads(value));
                hidden |= letter == 'x';
                break;
            }
        } else {
            places.push(arg);
        }
    }
    // 送り先が別にあるのに変数があれば、その中に送る指定が入り得る。
    if places.len() > 1 && places.iter().any(|p| p.starts_with(['$', '@'])) {
        return true;
    }
    let local = !hidden && !places.is_empty() && places.iter().all(|p| is_loopback(p));
    let query = get
        && !args
            .iter()
            .any(|a| a.starts_with("-X") || a.starts_with("--request"));
    (sends && !query && !local) || (more && places.is_empty())
}

/// 台本や、別の道具に渡す文章の中に、公開か課金の操作が文字として見えるか。
pub(crate) fn mentioned(text: &str) -> Vec<Found> {
    let mut found = Vec::new();
    for line in text.lines() {
        let words = tokens(line);
        for (at, word) in words.iter().enumerate() {
            let program = named(word);
            let vague = program.len() < 3 && !matches!(program.as_str(), "gh" | "az")
                || listed(PLAIN_WORDS, &program);
            if !is_outward(&program) || vague {
                continue;
            }
            let rest: Vec<&str> = words[at + 1..]
                .iter()
                .map(String::as_str)
                .take(24)
                .collect();
            let hit = if listed(PACKAGE, program.as_str()) {
                package(&program, &rest, false)
            } else if listed(CLOUD, program.as_str()) {
                // `vercel --prod` は、言葉がなくても公開する。
                let bare = program == "vercel"
                    && match rest.first() {
                        Some(next) => next.starts_with("--prod"),
                        None => at == 0,
                    };
                let near = rest.iter().filter(|w| !w.starts_with('-')).take(3);
                let writes = near.map(|w| w.to_ascii_lowercase()).any(|w| {
                    listed(WRITE_VERBS, w.as_str())
                        || w.starts_with("create-")
                        || w.starts_with("put-")
                        || w.starts_with("delete-")
                        || w == "api"
                });
                classify(&program, &rest, false)
                    .filter(|(found, _)| writes || bare || *found == rule::SECRET_READ)
            } else {
                classify(&program, &rest, false)
            };
            found.extend(hit.filter(|(rule, _)| *rule != rule::AUTH_CHANGE));
        }
    }
    if calls_out(text, SCRIPT_CALLS) || calls_out(text, DOTNET_CALLS) {
        found.push((
            rule::NETWORK_SEND,
            "台本の中に、外部への送信が見える".to_string(),
        ));
    }
    found
}

/// 引用、かっこ、読点を区切りとして、語に分ける。引用の中の空白も区切る。
pub(crate) fn tokens(line: &str) -> Vec<String> {
    line.split(|c: char| c.is_whitespace() || "'\"`,;()[]{}|&<>!".contains(c))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// よく使う部品の、送る呼び出し。
const SCRIPT_CALLS: &[&str] = &[
    "requests.post(",
    "requests.put(",
    "requests.patch(",
    "requests.delete(",
    "httpx.post(",
    "httpx.put(",
    "axios.post(",
    "axios.put(",
    "method:'post'",
    "method:\"post\"",
    "method='post'",
    "method=\"post\"",
];

/// PowerShellの文の中に、そのまま書ける呼び出し。
pub(crate) const DOTNET_CALLS: &[&str] = &[
    ".uploadstring(",
    ".uploadfile(",
    ".uploaddata(",
    ".uploadvalues(",
    ".postasync(",
    ".putasync(",
    ".deleteasync(",
];

/// 送る呼び出しと、このPCの外の送り先が、両方見えるか。
pub(crate) fn calls_out(text: &str, calls: &[&str]) -> bool {
    let lower: String = text
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect();
    let far = lower.match_indices("://").any(|(at, _)| {
        let end = lower[at + 3..]
            .find(['\'', '"', ')', ',', '\n'])
            .map_or(lower.len(), |n| at + 3 + n);
        !is_loopback(&lower[at..end])
    });
    far && calls.iter().any(|call| lower.contains(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(command: &str) -> Option<&'static str> {
        let words: Vec<&str> = command.split(' ').collect();
        classify(&name(words[0]), &words[1..], false).map(|(rule, _)| rule)
    }

    #[test]
    fn publishing_is_told_from_running_a_script_of_that_name() {
        for command in [
            "npm publish",
            "npm --prefix pkg publish",
            "yarn npm publish",
            "yarn workspace web publish",
            "pnpm -r publish",
            "cargo +nightly publish -p x",
            "docker push registry.example/x",
            "docker image push x",
            "docker compose push",
            "docker buildx build --push .",
            "docker build -o type=registry .",
            "vsce@latest publish",
            "gradlew :app:publish",
            "mvn deploy",
            "npm $SUB",
            "semantic-release",
            "dotnet nuget push x.nupkg",
            "dotnet publish -p:PublishProfile=Web",
            "expo publish",
            "composer publish",
            "swift package-registry publish a.b 1.0.0",
            "sbt publishSigned",
            "gradlew jib",
            "dart pub publish",
            "nx release",
            "xcrun altool --upload-app -f a.ipa",
        ] {
            assert_eq!(found(command), Some(rule::PACKAGE_PUBLISH), "{command}");
        }
        for command in [
            "npm run publish",
            "npm install publish",
            "npm test",
            "cargo run -- publish",
            "docker compose up -d",
            "docker run img push",
            "gradlew publishToMavenLocal",
            "twine check dist",
            "goreleaser build",
            "npm install $PKG",
            "dotnet publish -c Release",
            "dotnet build",
            "swift build",
            "expo start",
            "sbt publishLocal",
            "flutter build apk",
        ] {
            assert_eq!(found(command), None, "{command}");
        }
        assert_eq!(found("npm login"), Some(rule::AUTH_CHANGE));
    }

    #[test]
    fn a_cloud_cli_writes_unless_it_is_known_to_read() {
        for command in [
            "gh pr create",
            "gh pr merge 1",
            "gh release create v1",
            "gh run rerun 1",
            "gh api -X POST repos/a/b",
            "gh api -XPOST repos/a/b",
            "gh api repos/a/b -f x=1",
            "gh api graphql",
            "gh something-new list-of",
            "aws s3 cp a s3://bucket/a",
            "aws s3 rm s3://bucket/a",
            "aws ec2 run-instances",
            "gcloud run deploy x",
            "gcloud sql instances clone a b",
            "kubectl apply -f a.yaml",
            "terraform apply",
            "terraform state rm x",
            "rclone copy a remote:b",
            // 言葉がなくても公開する。
            "vercel",
            "vercel --prod",
            "vercel ./site",
            "now",
            "vercel --prod x",
            "sst deploy",
            "sst dev",
            "amplify push",
            "amplify init",
            "eas build",
            "kubectl annotate pod list",
            "heroku pipelines:promote status",
            "wrangler dev --remote",
            "tailscale funnel 8080",
        ] {
            assert_eq!(found(command), Some(rule::CLOUD_CLI), "{command}");
        }
        for command in [
            "gh pr view 1",
            "gh -R a/b pr list",
            "gh run list",
            "gh release view v1",
            "gh api repos/a/b",
            "gh --version",
            "aws s3 ls",
            "aws s3 cp s3://bucket/a ./a",
            "aws ec2 describe-instances",
            "gcloud compute instances list",
            "gcloud run services describe x",
            "kubectl -n x get pods",
            "terraform plan",
            "rclone copy remote:b C:/tmp",
            "vercel --version",
            "vercel ls",
            "vercel dev",
            "terraform init",
            "kubectl rollout status deploy/x",
            "heroku apps:info",
            "eas build --local",
            "tailscale status",
        ] {
            assert_eq!(found(command), None, "{command}");
        }
    }

    #[test]
    fn printing_a_key_is_never_only_reading() {
        for command in [
            "aws secretsmanager get-secret-value --secret-id x",
            "aws ssm get-parameter --name x --with-decryption",
            "aws sts get-session-token",
            "aws ecr get-login-password",
            "kubectl get secret x -o yaml",
            "kubectl -n a get secrets",
            "kubectl get secret/x",
            "kubectl config view --raw",
            "gcloud secrets versions access latest --secret x",
            "gcloud auth print-access-token",
            "az keyvault secret show --name x",
            "az account get-access-token",
            "gh auth token",
            "heroku config",
            "vault kv get x",
            "op read op://a/b",
        ] {
            assert_eq!(found(command), Some(rule::SECRET_READ), "{command}");
        }
        let script = "run(['aws', 'secretsmanager', 'get-secret-value'])";
        assert!(mentioned(script).iter().any(|f| f.0 == rule::SECRET_READ));
    }

    #[test]
    fn sending_counts_only_when_it_leaves_this_pc() {
        for command in [
            "curl -d a=b https://example.com",
            "curl -sSXPOST https://example.com",
            "curl --json {} https://example.com",
            "curl -d a=b http://localhost@example.com",
            "curl -d a=b http://localhost.example.com",
            "curl -d a=b http://127.0.0.1.example.com",
            "curl -d a=b http://localhost:1 https://example.com",
            "curl -x http://example.com -d a http://localhost",
            "curl --resolve localhost:80:192.0.2.1 -d a http://localhost",
            "curl -d a=b $URL",
            "curl $ARGS https://example.com",
            "wget --post-data=a http://example.com",
            "irm https://example.com -Method:Post",
            "http POST https://example.com a=b",
            "Send-MailMessage -To a",
        ] {
            assert_eq!(found(command), Some(rule::NETWORK_SEND), "{command}");
        }
        for command in [
            "curl -fsSL https://example.com -oFile",
            "curl -s $URL",
            "curl -H X:T https://example.com",
            "curl -G -d q=x https://example.com",
            "curl -X POST -d a=b http://localhost:3000/api",
            "curl -d a=b http://127.0.0.1:8000",
            "curl -d a=b http://[::1]:8000",
            "irm http://localhost:3000 -Method Post -Body x",
            "iwr https://example.com -OutFile a",
        ] {
            assert_eq!(found(command), None, "{command}");
        }
        for command in ["ssh host ls", "scp a host:b", "rsync -a a/ host:b/"] {
            assert_eq!(found(command), Some(rule::REMOTE_ACCESS), "{command}");
        }
        for command in ["scp host:a .", "rsync -a a/ b/", "rsync -a a/ D:/b/"] {
            assert_eq!(found(command), None, "{command}");
        }
    }

    #[test]
    fn operations_written_in_a_script_are_seen() {
        for text in [
            "subprocess.run(['npm', 'publish'])",
            "os.system(\"cargo publish\")",
            "execSync('gh release create v1')",
            "Start-Process npm -ArgumentList 'publish'",
            "npx -y @scope/vsce publish",
            "requests.post('https://example.com', data=x)",
            "fetch('https://example.com', { method: 'POST' })",
            "run(['curl', '-d', '@a', 'https://example.com'])",
        ] {
            assert!(!mentioned(text).is_empty(), "{text}");
        }
        for text in [
            "print('gh is a tool')",
            "import json; print(json.dumps({}))",
            "requests.post('http://localhost:8000')",
            "requests.get('https://example.com')",
            "see https://example.com/docs",
        ] {
            assert!(mentioned(text).is_empty(), "{text}: {:?}", mentioned(text));
        }
    }
}
