<p align="center">
  <img src="assets/logo.png" width="180" alt="RAM 모듈을 안고 있는 햄스터">
</p>

<h1 align="center">RAMster</h1>

<p align="center">
  맥의 메모리를 누가 쥐고 있는지 보고, 터미널에서 정리합니다.<br>
  <a href="README.md">English</a>
</p>

RAMster는 macOS용 바이너리 하나입니다. 실행 중인 프로세스를 에이전트 세션, 개발 서버, 빌드 데몬, 앱처럼 사람이 생각하는 단위로 묶어 보여 줍니다. 묶음마다 메모리를 얼마나 쥐고 있는지 표시하고, 규칙에 맞는 묶음을 미리 골라 두며, 확인한 묶음만 종료합니다.

- 사람은 TUI로, 스크립트와 코딩 에이전트는 JSON을 내는 CLI로 씁니다.
- 무엇을 권할지는 규칙이 정합니다. LLM도 네트워크 접근도 없습니다.
- `sudo`를 쓰지 않습니다. 커널에서 직접 읽고, 읽기 위해 다른 프로세스를 띄우지 않습니다.

## 설치

Apple Silicon 맥이 필요합니다.

```sh
curl -fsSL https://raw.githubusercontent.com/catuscio/ramster/main/install.sh | sh
```

최신 릴리스를 내려받아 SHA-256을 확인하고 `ramster`를 `~/.local/bin`에 놓습니다. 다른 폴더에 놓으려면 `RAMSTER_INSTALL_DIR`을 지정합니다.

소스에서 빌드하려면 Rust 1.88 이상에서 다음을 실행합니다.

```sh
cargo install --git https://github.com/catuscio/ramster
```

## TUI로 정리하기

터미널에서 `ramster`를 실행합니다.

규칙에 맞는 행은 선택된 상태로 열립니다. 행을 바꾸고 **Enter**를 누른 뒤, 확인 화면을 읽고 **y**를 누릅니다. 그러면 TUI를 닫고 선택한 동작을 실행한 다음, 결과와 전후 메모리 수치를 출력합니다.

| 키 | 동작 |
|---|---|
| `Tab`, `Shift-Tab`, `1`–`4` | Sessions, Dev, Apps, System 탭 전환 |
| `↑` `↓`, `j` `k` | 이동 |
| `Space` | 유지와 첫 번째 동작 사이를 전환 |
| `←` `→`, `h` `l` | 그 행이 받을 수 있는 동작을 차례로 선택 |
| `/` | 모든 탭에서 제목, 명령, id로 검색 |
| `a` | 50MB 미만 행 펼치기 |
| `K`, `C` | 이 행의 대상을 항상 유지, 또는 항상 정리 |
| `g`, `[` `]` | 그래프 켜고 끄기, 기간 바꾸기 |
| `Enter` 다음 `y` | 확인하고 실행 |
| `q` | 아무것도 하지 않고 종료 |

확인 화면은 행마다 `rule` 또는 `hand`를 표시합니다. 규칙이 고른 행과 직접 고른 행을 구분할 수 있습니다.

## 무엇을 보여 주는가

| 탭 | 내용 | 동작 |
|---|---|---|
| Sessions | Claude Code와 Codex 세션. 자식 프로세스 포함 | 유지, 휴면, 닫기 |
| Dev | 개발 서버(포트를 열고 있는 것), Gradle·Kotlin 데몬, 그 밖의 개발 프로세스 | 유지, 종료 |
| Apps | 앱. 헬퍼 프로세스 포함 | 유지, 재시작, 종료 |
| System | 그 밖에 내 소유인 것 | 없음 |

- **kill**은 프로세스 트리 전체에 뿌리부터 SIGTERM을 보내고 기다립니다. `--force`를 주면 남은 것에 SIGKILL을 보냅니다.
- **quit**은 Dock의 종료와 같은 방식으로 앱에 종료를 요청합니다. 앱이 저장할 기회를 갖습니다. `--force`를 줘도 앱에는 신호를 보내지 않습니다.
- **restart**는 앱을 종료한 뒤 뒤에서 다시 엽니다.
- **hibernate**와 **close**는 세션이 [cmux](https://cmux.com)에서 돌 때 터미널 탭에 작용합니다. 아래 [에이전트 세션과 cmux](#에이전트-세션과-cmux)를 보세요.

RAMster가 실행 중인 세션, Finder·Dock·loginwindow 같은 시스템 앱, 다른 사용자의 프로세스에는 작용하지 않습니다.

## 규칙

규칙은 동작을 미리 골라 둘 뿐이고, 실행은 확인한 뒤에만 됩니다.

| 규칙 | 기본값 | 설정 이름 |
|---|---|---|
| CPU 사용이 이보다 낮은 Gradle·Kotlin 데몬을 종료 | 1% | `daemon_max_cpu_pct` |
| 터미널 없이 이만큼 오래 뜬 개발 서버를 종료 | 24시간 | `dev_server_min_age_hours` |
| 이만큼 유휴인 에이전트 세션을 휴면 | 3일 | `agent_idle_days` |
| 이만큼 이상 쥔 메신저 앱을 재시작 | 1GB | `messenger_min_gb`, `messengers` |

기준값은 launchd 작업을 미리 고르지 않습니다. 포트를 여는 LaunchAgent 같은 것은 일부러 터미널 없이 도는 것이기 때문입니다.

설정은 `~/.config/ramster/config.toml`에 있습니다. `K`나 `C`를 처음 누를 때 파일이 생깁니다. 파일이 없으면 기본값을 씁니다.

두 목록이 기준값보다 우선합니다. **항상 유지**에 넣은 것은 어떤 규칙에도 걸리지 않고, **항상 정리**에 넣은 것은 매번 선택됩니다. 목록의 항목은 대상이 다시 시작돼도 바뀌지 않는 key입니다. 예: `app:Slack`, `dev:~/work/shop-api::manage.py runserver :8000`.

```sh
ramster rule list
ramster rule keep 'dev:~/work/shop-api::manage.py runserver :8000'
ramster rule clean app:Slack
ramster rule forget app:Slack
```

규칙을 바꾸면 파일 전체를 다시 쓰므로 파일 안의 주석은 사라집니다.

## 명령줄

TUI가 하는 일은 전부 명령으로도 할 수 있습니다. 명령마다 도움말이 있습니다: `ramster apply --help`.

```sh
ramster list                      # 같은 묶음을 텍스트로
ramster list --json               # id, 종류, key, 메모리, 규칙이 고른 동작
ramster apply --dry-run tree:4121@1796042920=kill
ramster apply app:Slack=restart tree:4121@1796042920=kill
ramster sample                    # 기록 한 줄 남기기
```

id는 `ramster list`에서 나옵니다. `tree:<pid>@<start>`는 뿌리 프로세스의 pid와 시작 시각으로 프로세스 트리를 가리킵니다. 신호를 보내기 직전에 둘 다 다시 확인하므로, pid가 재사용된 다른 프로세스를 건드리지 않습니다.

`ramster apply`는 실행 전에 모든 요청을 먼저 해석합니다. 인자 하나라도 형식이 틀리면 아무것도 실행하지 않습니다.

| 종료 코드 | 뜻 |
|---|---|
| 0 | 모든 요청이 대상을 종료했거나, `keep`이었거나, 이미 없는 것을 가리킴 |
| 1 | 거부된 요청이 있거나 살아남은 프로세스가 있음 |
| 2 | 사용법 오류, 또는 설정을 읽을 수 없음. 아무것도 실행하지 않음 |

`--json`을 주면 결과마다 `outcome`(`done`, `kept`, `survived`, `refused`, cmux가 거절하면 `declined`, 모의 실행에서는 `would_run`)이 있고, 거부일 때는 `reason`이 붙습니다.

| reason | 뜻 |
|---|---|
| `gone` | 그 id로 실행 중인 것이 없음 |
| `stale` | 그 pid를 지금은 다른 프로세스가 쓰고 있음 |
| `not_an_item` | 프로세스는 있지만 항목이 아니라 항목의 구성원임 |
| `not_allowed` | 이 종류의 항목은 그 동작을 받지 않음 |
| `current_session` | RAMster가 실행 중인 세션이 들어 있음 |
| `not_ours` | 시스템 또는 다른 사용자의 것 |
| `unsupported` | 이 항목에는 그 동작을 실행할 수 없음 |
| `not_sent` | 앱에 종료 요청을 보낼 수 없었음 |

## 그래프

TUI는 메뉴 막대 모니터가 보여 주는 사용률(%)이 아니라 **메모리 요구량**을 그립니다. 요구량은 커널의 와이어드 메모리에 내 프로세스 전체의 footprint를 더한 값입니다. 시스템이 RAM이든 스왑이든 어딘가에 들고 있어야 하는 양입니다.

이 일에는 요구량이 정직한 숫자입니다. 며칠째 유휴인 프로세스는 대부분 스왑에 나가 있어서, 종료해도 사용률은 거의 움직이지 않습니다. 요구량은 그 프로세스의 footprint만큼 정확히 줄어듭니다.

- **Release preview**는 요구량을 종류별로 쌓고, 선택한 행이 풀어 줄 부분을 따로 표시합니다. RAM 크기 위치에 기준선이 있습니다.
- **Memory held now**는 실행 중인 프로세스를 각자 시작한 시점에 놓습니다. 지금 쥐고 있는 메모리가 언제부터 쌓였는지 보여 줍니다. 시작 시각과 현재 크기로 재구성한 그림이고, 기록된 과거가 아닙니다.
- 그래프 위의 점은 실제 측정값입니다. RAMster는 실행될 때마다 `~/.local/state/ramster/history.jsonl`에 한 줄을 남깁니다. 백그라운드 수집기는 설치하지 않습니다. 주기적으로 기록하려면 launchd나 cron에서 `ramster sample`을 부르면 됩니다.

## 머리줄의 `leak`

일부 macOS 26 버전은 `#!`로 시작하는 스크립트가 실행될 때마다 와이어드 커널 메모리를 약 1KiB씩 흘립니다. 이 메모리는 커널 영역 `data.kalloc.1024`에 쌓이고 재시작해야만 풀립니다. 에이전트 도구를 많이 돌리는 맥은 하루에 수백 MB를 잃을 수 있습니다. [이 글](https://photon.codes/blog/we-found-a-kernel-memory-leak-in-macos-that-any-shell-script-can-trigger)이 이 누수를 설명합니다.

RAMster는 그 영역이 1GiB 이상일 때 크기와 하루 증가량을 보여 줍니다. 이 메모리는 어떤 프로세스의 것도 아니어서 정리로는 풀리지 않습니다. 숫자가 크면 재시작해야 합니다.

## 재시작과 복원

> 이 부분은 실험 단계입니다. 이 저장소의 검증은 모의 실행만 돌립니다. 실제 재시작, 로그인 후 복원, cmux의 휴면과 닫기는 어떤 검증도 실제로 실행해 보지 않았습니다. 처음 쓰기 전에 `ramster reboot --dry-run`을 실행해 결과를 읽어 보세요.

```sh
ramster reboot --dry-run     # 일어날 일을 전부 출력만 하고 아무것도 바꾸지 않음
ramster reboot               # TUI에서 고른 뒤 재시작
ramster reboot --yes         # 규칙이 고른 대로 진행. 스크립트와 에이전트용
```

`ramster reboot`는 실행 중인 것을 기록하고, 취소할 수 있는 10초 카운트다운을 보여 준 뒤, 고른 것을 정리하고 macOS에 재시작을 요청합니다. 로그인하면 `ramster restore`가 한 번 저절로 실행됩니다.

| 대상 | 돌아오는 방식 |
|---|---|
| cmux 창, 분할, 탭, 에이전트 세션 | cmux가 스스로 복원 |
| 실행 중이던 앱 | RAMster가 다시 엶 |
| 개발 서버 | RAMster가 서버마다 cmux 탭을 만들어 원래 폴더에서 원래 명령으로 실행. 환경 변수는 복원되지 않음 |
| cmux가 이어 주지 않는 세션 | 보고서에 붙여 넣을 명령을 적어 줌 |
| 진행 중이던 턴, 백그라운드 작업 | 돌아오지 않음 |
| 정리하기로 고른 것 | 다시 띄우지 않음 |

무엇이 돌아왔고 무엇이 돌아오지 않았는지는 `~/.local/state/ramster/restore-report.txt`에 적힙니다. 1분이 지나도 macOS가 재시작하지 않으면 `ramster reboot`는 아직 실행 중인 앱을 알려 줍니다. 복원 예약은 그대로 남고, 하루 안에 실제로 재시작했을 때만 실행됩니다. `ramster restore --cancel`로 예약을 취소할 수 있습니다.

다른 에이전트 세션이 작업 중이면 `ramster reboot`는 멈춥니다. `--force`를 주면 이 확인을 건너뜁니다. Codex 세션은 작업 중인지 알 수 없어서 이 확인에 걸리지 않습니다.

터미널 없이 실행할 때는 `--yes`가 있어야 합니다. `--yes`를 주면 규칙이 고른 대로 진행하고 시스템 알림 창에서 카운트다운합니다. 아무도 취소를 누르지 않으면 재시작합니다.

복원은 `~/Library/LaunchAgents/ramster.restore.plist`의 launch agent가 실행합니다. RAMster는 재시작 전에 이 파일을 쓰고, 복원이 끝나면 지웁니다.

알려진 한계가 하나 있습니다. cmux는 자기 안에서 시작된 프로세스의 명령만 받도록 설정할 수 있습니다. 그 설정에서는 복원이 cmux 밖에서 실행되므로 개발 서버를 다시 띄우지 못합니다. 이때는 보고서에 붙여 넣을 명령이 적힙니다. 앱은 그대로 다시 열리고, cmux의 탭도 cmux가 스스로 복원합니다.

## 에이전트 세션과 cmux

세션의 제목, 상태, 마지막 메시지 시각은 Claude Code가 `~/.claude` 아래에 남기는 파일에서 읽습니다.

세션이 cmux에서 돌면 RAMster는 그 탭에 작용합니다. 이 두 동작은 실험 단계입니다.

- **hibernate**는 cmux에 에이전트를 멈추고 탭은 남겨 두라고 요청합니다. 탭을 다시 열면 cmux가 세션을 이어 줍니다. 에이전트가 화면에 보이거나, 작업 중이거나, 백그라운드 작업이 있으면 cmux가 거절하고, RAMster는 cmux가 한 말을 그대로 보고합니다.
- **close**는 탭을 닫습니다.

cmux 밖에서는 **close**가 세션의 프로세스 트리를 종료하고, **hibernate**는 제공되지 않습니다. 닫은 세션은 `claude --resume <세션 id>`로 이어 갈 수 있습니다.

## RAMster가 하지 않는 것

- `sudo`를 쓰지 않고, 네트워크 코드가 없습니다.
- 시스템을 읽으려고 다른 프로세스를 띄우지 않습니다. 예외는 하나입니다. cmux 탭에 작용할 때 `cmux` 명령을 실행합니다.
- 확인하지 않은 것은 종료하지 않습니다. 규칙대로 진행하는 `ramster reboot --yes`만 예외입니다.
- 앱, 자신이 실행 중인 세션, 시스템 앱, 다른 사용자의 프로세스에는 신호를 보내지 않습니다.

이 중 둘은 도구가 지킵니다. `src/sys` 밖의 `unsafe` 코드는 컴파일러가 거부하고, cmux 모듈 밖의 `std::process::Command`는 clippy가 거부합니다.

## 파일

| 경로 | 내용 |
|---|---|
| `~/.config/ramster/config.toml` | 기준값, 항상 유지·항상 정리 목록. `RAMSTER_CONFIG`로 경로 변경 |
| `~/.local/state/ramster/history.jsonl` | 줄마다 측정 표본 하나. `RAMSTER_STATE_DIR`로 폴더 변경 |
| `~/.local/state/ramster/restore.json`, `restore-report.txt`, `restore.log` | `ramster reboot`와 `ramster restore`가 씀 |

## 빌드와 검증

```sh
cargo build --release
cargo test --release
cargo clippy --all-targets -- -D warnings
```

`scripts/`의 스크립트는 실제 맥에서 실제 바이너리를 검증합니다. 시험용 프로세스를 직접 띄워 그것만 종료하고, 규칙은 아무것도 걸리지 않는 설정으로만 돌립니다.

```sh
python3 scripts/check_apply.py
python3 scripts/check_reboot.py     # 모의 실행만 하므로 재시작할 수 없음
```

`scripts/release.sh <태그> <폴더>`는 중립 폴더에서 릴리스 압축 파일을 만들어, 빌드한 기계의 경로가 바이너리에 남지 않게 합니다.

## 제거

```sh
rm ~/.local/bin/ramster
rm -rf ~/.config/ramster ~/.local/state/ramster
rm -f ~/Library/LaunchAgents/ramster.restore.plist
```

## 라이선스

MIT. [LICENSE](LICENSE)를 보세요.
