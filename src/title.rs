//! What a person knows a dev process by. The TUI shows it as the row's
//! title, and `inventory` puts its command part in the item's key, so the
//! name on screen and the identity the rules match on are the same text.

use std::borrow::Cow;
use std::iter;
use std::path::Path;

use crate::inventory::is_interpreter;
use crate::model::{Item, ItemId, Kind, Snapshot};

/// Interpreter options that take the next argument as their value.
const VALUE_OPTIONS: &[&str] = &[
    "-cp",
    "-classpath",
    "--class-path",
    "--module-path",
    "--add-opens",
    "--add-exports",
    "--add-modules",
    "-W",
    "-X",
    "-r",
    "--require",
    "--import",
    "--loader",
];
/// Interpreter options that run the next argument as code.
const CODE_OPTIONS: &[&str] = &["-c", "-e", "--eval"];
/// Interpreter options whose next argument names what runs, as a script would.
const RUN_OPTIONS: &[&str] = &["-m", "-jar"];
const LOCAL_HOSTS: &[&str] = &["0.0.0.0", "127.0.0.1", "localhost", "[::]", "[::1]"];

/// What a piece of a title is, so the screen can tell the pieces apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Folder,
    Program,
    Arg,
    /// A local listening address, as `:8000`.
    Port,
    /// The spaces between the other pieces.
    Gap,
}

/// The title a row shows: `dev_parts` joined for a dev process tree, the
/// inventory's title for everything else.
pub fn title<'a>(item: &'a Item, snapshot: &Snapshot) -> Cow<'a, str> {
    match title_parts(item, snapshot) {
        Parts::Plain(title) => Cow::Borrowed(title),
        Parts::Dev(parts) => Cow::Owned(join(&parts)),
    }
}

/// `title` in pieces.
pub enum Parts<'a> {
    Plain(&'a str),
    /// Joined, the pieces are `title`'s text.
    Dev(Vec<(Role, String)>),
}

pub fn title_parts<'a>(item: &'a Item, snapshot: &Snapshot) -> Parts<'a> {
    let (Kind::DevServer | Kind::Daemon | Kind::Other, ItemId::Tree(root)) = (item.kind, &item.id)
    else {
        return Parts::Plain(&item.title);
    };
    let args = snapshot
        .procs
        .get(&root.pid)
        .and_then(|p| p.own.as_ref())
        .filter(|own| own.start == root.start && !own.args.is_empty())
        .map(|own| own.args.as_slice());
    match args {
        Some(args) => Parts::Dev(dev_parts(item.cwd.as_deref(), &snapshot.home, args)),
        None => Parts::Plain(&item.title),
    }
}

/// What a person knows a dev process by, in pieces: the last folder of its
/// working directory and two spaces, then `dev_command`'s words one space
/// apart. The folder is left out when it is `/` or home, or when the
/// command already names it.
fn dev_parts(cwd: Option<&Path>, home: &Path, args: &[String]) -> Vec<(Role, String)> {
    let words = command(args);
    let folder = cwd
        .filter(|&dir| dir != home)
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy())
        .filter(|name| {
            !words
                .iter()
                .flat_map(|w| w.split(' '))
                .any(|word| word == name)
        });
    let mut parts = Vec::new();
    if let Some(folder) = folder {
        parts.push((Role::Folder, folder.into_owned()));
        parts.push((Role::Gap, "  ".to_owned()));
    }
    for (at, word) in words.into_iter().enumerate() {
        let role = if at == 0 {
            Role::Program
        } else if is_port(&word) {
            Role::Port
        } else {
            Role::Arg
        };
        if at > 0 {
            parts.push((Role::Gap, " ".to_owned()));
        }
        parts.push((role, word));
    }
    parts
}

fn join(parts: &[(Role, String)]) -> String {
    parts.iter().map(|(_, text)| text.as_str()).collect()
}

/// What `word` makes of a local listening address.
fn is_port(word: &str) -> bool {
    word.strip_prefix(':')
        .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// The program and the arguments that say what it runs: the title without
/// its folder.
pub fn dev_command(args: &[String]) -> String {
    command(args).join(" ")
}

/// An interpreter gives way to the script, module or jar it runs, and its own
/// options are dropped; code passed with `-c` stays behind the interpreter.
fn command(args: &[String]) -> Vec<String> {
    let Some((first, rest)) = args.split_first() else {
        return Vec::new();
    };
    let program = basename(first);
    if !is_interpreter(program) {
        return iter::once(program.to_owned())
            .chain(rest.iter().map(|a| word(a)))
            .collect();
    }
    let mut at = 0;
    let mut named = false;
    while let Some(arg) = rest.get(at).map(String::as_str) {
        if CODE_OPTIONS.contains(&arg) {
            return [program, arg]
                .map(str::to_owned)
                .into_iter()
                .chain(rest.get(at + 1).map(|code| squash(code)))
                .chain(rest.iter().skip(at + 2).map(|a| word(a)))
                .collect();
        }
        if RUN_OPTIONS.contains(&arg) {
            at += 1;
            named = true;
            break;
        }
        if !arg.starts_with('-') {
            break;
        }
        at += if VALUE_OPTIONS.contains(&arg) { 2 } else { 1 };
    }
    let Some(main) = rest.get(at) else {
        return vec![program.to_owned()];
    };
    let main = if program == "java" && !named && !main.contains('/') {
        main.rsplit('.').next().unwrap_or(main).to_owned()
    } else {
        word(main)
    };
    iter::once(main)
        .chain(rest.iter().skip(at + 1).map(|a| word(a)))
        .collect()
}

/// An argument as a person reads it: a path by its last part, a local
/// listening address by its port.
fn word(arg: &str) -> String {
    if let Some((key, value)) = arg.split_once('=').filter(|(key, _)| key.starts_with('-')) {
        return format!("{key}={}", word(value));
    }
    if let Some((host, port)) = arg.rsplit_once(':')
        && LOCAL_HOSTS.contains(&host)
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        return format!(":{port}");
    }
    if arg.contains('/') {
        return basename(arg).to_owned();
    }
    squash(arg)
}

/// The last part of `path`, trailing slashes aside; `path` itself when it
/// has no other.
pub fn basename(path: &str) -> &str {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// `path` with `home`, as whole path components, shown as `~`.
pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => match rest.to_string_lossy() {
            rest if rest.is_empty() => "~".to_owned(),
            rest => format!("~/{rest}"),
        },
        _ => path.to_string_lossy().into_owned(),
    }
}

/// `text` whole when it has at most `head + tail + 3` chars, else its first
/// `head` and last `tail` chars around ` … `.
pub fn fit(text: &str, head: usize, tail: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= head + tail + 3 {
        return text.to_owned();
    }
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head} … {tail}")
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Role, dev_command, dev_parts, fit, join, tilde};

    #[test]
    fn home_shows_as_a_tilde_only_as_whole_path_components() {
        let home = Path::new("/home/u");
        for (path, shown) in [
            ("/home/u", "~"),
            ("/home/u/web/server.js", "~/web/server.js"),
            ("/home/user2/web", "/home/user2/web"),
            ("/srv/home/u", "/srv/home/u"),
            ("web", "web"),
        ] {
            assert_eq!(tilde(Path::new(path), home), shown, "{path}");
        }
        assert_eq!(
            tilde(Path::new("/home/u/web"), Path::new("")),
            "/home/u/web"
        );
    }

    #[test]
    fn fit_cuts_the_middle_only_past_head_and_tail_and_the_mark() {
        let text: String = ('a'..='z').collect();
        assert_eq!(fit(&text, 10, 13), text, "26 chars fit in 10 + 3 + 13");
        assert_eq!(fit(&text, 10, 12), "abcdefghij … opqrstuvwxyz");
        assert_eq!(
            fit("한국어 제목입니다", 2, 2),
            "한국 … 니다",
            "counts chars, not bytes"
        );
    }

    fn dev_title(cwd: Option<&Path>, home: &Path, args: &[String]) -> String {
        join(&dev_parts(cwd, home, args))
    }

    #[test]
    fn the_parts_join_into_the_title_and_name_folder_program_and_ports() {
        let args = |args: &[&str]| -> Vec<String> { args.iter().map(|a| a.to_string()).collect() };
        let home = Path::new("/home/u");
        let server = args(&["/usr/bin/python3", "manage.py", "runserver", "0.0.0.0:8000"]);
        let parts = dev_parts(Some(Path::new("/home/u/shop")), home, &server);
        assert_eq!(
            parts
                .iter()
                .map(|(role, text)| (*role, text.as_str()))
                .collect::<Vec<_>>(),
            [
                (Role::Folder, "shop"),
                (Role::Gap, "  "),
                (Role::Program, "manage.py"),
                (Role::Gap, " "),
                (Role::Arg, "runserver"),
                (Role::Gap, " "),
                (Role::Port, ":8000"),
            ]
        );
        for (cwd, args, title) in [
            (
                Some("/home/u/shop"),
                server,
                "shop  manage.py runserver :8000",
            ),
            (
                Some("/tmp/x"),
                args(&["python3", "-c", "x = 1  # :1"]),
                "python3 -c x = 1 # :1",
            ),
            (
                None,
                args(&["/home/u/bin/worker", "--queue", "mail"]),
                "worker --queue mail",
            ),
            (
                Some("/srv/api"),
                args(&["java", "-jar", "/srv/api/api.jar"]),
                "api  api.jar",
            ),
        ] {
            let cwd = cwd.map(Path::new);
            let parts = dev_parts(cwd, home, &args);
            let text = |parts: &[(Role, String)]| -> String {
                parts.iter().map(|(_, t)| t.as_str()).collect()
            };
            assert_eq!(text(&parts), title);
            assert_eq!(dev_title(cwd, home, &args), title);
            let command = match parts[0].0 {
                Role::Folder => &parts[2..],
                _ => &parts[..],
            };
            assert_eq!(text(command), dev_command(&args), "the key's text");
        }
    }

    fn title(cwd: &str, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        dev_title(
            Some(Path::new(cwd)).filter(|c| !c.as_os_str().is_empty()),
            Path::new("/home/u"),
            &args,
        )
    }

    #[test]
    fn a_script_shows_its_folder_name_and_arguments() {
        assert_eq!(
            title(
                "/home/u/work/shop-admin",
                &[
                    "/usr/local/bin/python3.12",
                    "-u",
                    "manage.py",
                    "runserver",
                    "0.0.0.0:8000"
                ],
            ),
            "shop-admin  manage.py runserver :8000"
        );
        assert_eq!(
            title(
                "/home/u/web",
                &[
                    "node",
                    "--max-old-space-size=4096",
                    "--require",
                    "/home/u/web/hook.js",
                    "/home/u/web/node_modules/.bin/next",
                    "dev",
                    "--port",
                    "3000",
                ],
            ),
            "web  next dev --port 3000"
        );
    }

    #[test]
    fn a_java_main_class_shows_its_last_part_and_drops_the_folder_it_names() {
        assert_eq!(
            title(
                "/home/u/.gradle/daemon/8.8",
                &[
                    "/opt/jdk/bin/java",
                    "-Xmx2g",
                    "-cp",
                    "/home/u/.gradle/wrapper/dists/gradle-8.8/lib/gradle-launcher.jar",
                    "-Dfile.encoding=UTF-8",
                    "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                    "8.8",
                ],
            ),
            "GradleDaemon 8.8"
        );
        assert_eq!(
            title(
                "/srv/api",
                &[
                    "java",
                    "-jar",
                    "/srv/api/build/api-1.2.jar",
                    "--server.port=8080"
                ]
            ),
            "api  api-1.2.jar --server.port=8080"
        );
    }

    #[test]
    fn code_and_modules_stay_readable() {
        assert_eq!(
            title(
                "/",
                &[
                    "/usr/bin/python3",
                    "-c",
                    "import time\ntime.sleep(600)  # tag-1"
                ]
            ),
            "python3 -c import time time.sleep(600) # tag-1"
        );
        assert_eq!(
            title(
                "/home/u",
                &["python3", "-m", "http.server", "127.0.0.1:9000"]
            ),
            "http.server :9000"
        );
        assert_eq!(title("/tmp/x", &["node"]), "x  node");
    }

    #[test]
    fn a_binary_keeps_its_arguments_with_paths_shortened() {
        assert_eq!(
            title(
                "/opt/data/db",
                &[
                    "/opt/pg/bin/postgres",
                    "-D",
                    "/opt/data/db",
                    "--config=/etc/pg/main.conf"
                ],
            ),
            "postgres -D db --config=main.conf"
        );
        assert_eq!(
            title("", &["/home/u/bin/worker", "--queue", "mail"]),
            "worker --queue mail"
        );
    }
}
