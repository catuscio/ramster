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

/// The title a row shows: `dev_title` for a dev process tree, the
/// inventory's title for everything else.
pub fn title<'a>(item: &'a Item, snapshot: &Snapshot) -> Cow<'a, str> {
    let (Kind::DevServer | Kind::Daemon | Kind::Other, ItemId::Tree(root)) = (item.kind, &item.id)
    else {
        return Cow::Borrowed(&item.title);
    };
    let args = snapshot
        .procs
        .get(&root.pid)
        .and_then(|p| p.own.as_ref())
        .filter(|own| own.start == root.start && !own.args.is_empty())
        .map(|own| own.args.as_slice());
    match args {
        Some(args) => Cow::Owned(dev_title(item.cwd.as_deref(), &snapshot.home, args)),
        None => Cow::Borrowed(&item.title),
    }
}

/// What a person knows a dev process by: the last folder of its working
/// directory, then the program and the arguments that say what it runs. The
/// folder is left out when it is `/` or home, or when the command already
/// names it.
pub fn dev_title(cwd: Option<&Path>, home: &Path, args: &[String]) -> String {
    let command = dev_command(args);
    let folder = cwd
        .filter(|&dir| dir != home)
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy())
        .filter(|name| !command.split(' ').any(|word| word == name));
    match folder {
        Some(folder) => format!("{folder}  {command}"),
        None => command,
    }
}

/// The program and the arguments that say what it runs: `dev_title` without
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
    let program = base(first);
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
        return base(arg).to_owned();
    }
    squash(arg)
}

fn base(path: &str) -> &str {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::dev_title;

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
