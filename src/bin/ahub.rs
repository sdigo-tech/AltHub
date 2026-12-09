//! `ahub`: command-line tool for Alt Hub (diagnostics, install, and device commands).

use anyhow::{bail, Result};
use alt_hub::{config, paths, resolve, status::Status};

const HELP: &str = "\
ahub — Alt Hub のコマンドラインツール（診断・インストール・機器の操作）

使い方:
  ahub devices [--no-probe] [--json]   機器の一覧（HID++ は読み取りの問い合わせだけ）
  ahub ghub [--json]                   公式 G HUB の部品の動作状況
  ahub foreground [--watch]            前面ウィンドウとプロファイルの判定
  ahub register <id> [--name 表示名] [--delay 秒]
                                      数秒後に前面にあるアプリを、プロファイル <id> に登録
  ahub unregister <パスまたは実行ファイル名>
                                      アプリの登録を外す
  ahub windows                         切り替えられるアプリと、実行ファイルのパスを読めるか
  ahub profile list                    プロファイルと登録アプリの一覧
  ahub profile rename <id> <表示名>    名前を変える
  ahub profile copy <元id> <新id> <表示名>
                                      複製（アプリの登録は複製しない）
  ahub profile remove <id>             削除（デスクトップ既定は消せない）
  ahub profile export <ファイル>       書き出し
  ahub profile import <ファイル> [--yes]
                                      読み込み（--yes がなければ差分を見せるだけ）
  ahub config init|show|check          プロファイル設定の作成・表示・点検
  ahub install                         設定フォルダーの bin に入れ、自動起動とスタートメニューを登録して起動
  ahub uninstall                       常駐を止め、自動起動とスタートメニューを外し、bin を消す（設定は残す）
  ahub autostart enable|disable|status ログオン時の自動起動（スタートアップのショートカット）
  ahub autostart admin on|off          常駐を管理者として起動する（タスクスケジューラ。切り替えに確認が 1 回出る）
  ahub status                          常駐プロセスの状態
  ahub stop                            常駐を正しく終了させる（G キーを本体に戻してから終わる）
  ahub onboard show|dump|set-button|set-led|select|mode|restore <機器> ...
                                      本体プロファイルの表示・保存・ボタン変更・切替・復元
  ahub light <機器> <種類> [#RRGGBB] [ミリ秒]
                                      キーボードの光り方を試す（RAM だけ。release で戻す）
  ahub perkey <機器> info | <#RRGGBB> [番号=#RRGGBB ...]
                                      キーごとの色を試す（RAM だけ。番号は 1＝A、light release で戻す）
  ahub brightness <機器> [0〜100]      キーボードの明るさを見る・変える
  ahub analog <機器> [actuation <mm>|rt <mm|off>|restore|check|files]
                                      磁気スイッチのキーボードの作動点（変更は今だけ。restore で戻す）
  ahub check-update                    新しい版が出ていないか GitHub で確かめる（ダウンロードはしない）
  ahub protect                         保護中の機器の一覧（protect.json。変えるとすぐ反映）

設定を変えると、常駐プロセスは 2 秒以内に読み直す。

設定の場所: %USERPROFILE%\\.alt-hub（AHUB_HOME で変更可）";

fn main() {
    // As administrator (the step behind the prompt), the settings folder is guarded like the
    // resident's: no AHUB_HOME, no writes through links.
    paths::set_admin(alt_hub::win::actions::elevated());
    alt_hub::crash::install("ahub");
    if let Err(e) = run() {
        eprintln!("エラー: {:#}", e);
        // The administrator step runs without a window: keep its reason where the user can read it.
        if std::env::args().nth(1).as_deref() == Some("admin-apply") {
            let f = paths::log_dir().join("admin.log");
            if paths::check_write(&f).is_err() {
                std::process::exit(1);
            }
            let line = format!("{} {:#}\n", alt_hub::status::unix_ms(), e);
            let _ = std::fs::OpenOptions::new().create(true).append(true).open(f).and_then(|mut h| std::io::Write::write_all(&mut h, line.as_bytes()));
        }
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    // Distinct HID++ software ID per process (ahubd 0x0E, settings window 0x0C, CLI 0x0D).
    alt_hub::win::hidpp::set_software_id(0x0D);
    let args: Vec<String> = std::env::args().skip(1).collect();
    // --allow-ghub is taken out here, so commands reading their arguments in order do not see it.
    ALLOW_GHUB.store(args.iter().any(|a| a == "--allow-ghub"), std::sync::atomic::Ordering::Relaxed);
    let args: Vec<String> = args.into_iter().filter(|a| a != "--allow-ghub").collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let json = has("--json");
    match args.first().map(String::as_str) {
        Some("devices") => devices(!has("--no-probe"), json),
        Some("protect") => {
            let l = alt_hub::protect::list();
            println!("保護の一覧：{}", alt_hub::protect::file().display());
            if let Some(why) = &l.broken {
                println!("  {}", why);
            } else if l.is_empty() {
                println!("  保護中の機器はありません（ファイルがないか、空です）");
            } else {
                println!("  USB PID    {}", l.usb_pids.join(", "));
                println!("  ユニットID {}", l.unit_ids.join(", "));
                println!("  モデルID   {}", l.model_ids.join(", "));
            }
            Ok(())
        }
        Some("ghub") => ghub(json),
        Some("foreground") => foreground(has("--watch")),
        Some("register") => register(&args),
        Some("windows") => windows_list(),
        Some("unregister") => unregister(&args),
        Some("profile") => profile_cmd(&args),
        Some("onboard") => onboard_cmd(&args),
        Some("install") => install(),
        Some("pin") => {
            let id = args.get(1).ok_or_else(|| anyhow::anyhow!("ahub pin <プロファイルの id>"))?;
            send_remote(&format!("pin {}", id))?;
            println!("「{}」に固定しました（`ahub auto` で自動に戻ります）", id);
            Ok(())
        }
        Some("auto") => {
            send_remote("auto")?;
            println!("自動切替に戻しました");
            Ok(())
        }
        Some("reload") => {
            if send_remote("reload")? {
                println!("読み直しました。ただし注意があります（`ahub status` の「設定」の行を確認してください）");
            } else {
                println!("常駐に設定を読み直させました");
            }
            Ok(())
        }
        Some("admin-apply") => {
            // The step behind the administrator prompt (from `autostart admin`, install, uninstall).
            if !alt_hub::win::actions::elevated() {
                bail!("管理者として実行されていません");
            }
            use alt_hub::win::autostart as a;
            match (args.get(1).map(String::as_str), args.get(2)) {
                (Some("on"), Some(src)) => a::install_admin(std::path::Path::new(src), args.get(3).map(|h| (h.as_str(), args.get(4).map(String::as_str)))),
                (Some("off"), _) => a::uninstall_admin(),
                // The apps run as administrator that may get macros ("path|path", paths cannot
                // contain "|").
                (Some("apps"), list) => {
                    let paths: Vec<String> = list.map(|l| l.split('|').filter(|p| !p.is_empty()).map(String::from).collect()).unwrap_or_default();
                    a::set_admin_allowed_apps(&paths)
                }
                _ => bail!("ahub admin-apply on <フォルダー> | off | apps <パス|パス>"),
            }
        }
        Some("open-as-user") => {
            // Diagnostic: start a program through Explorer, as the resident does as administrator.
            let Some(p) = args.get(1) else { bail!("ahub open-as-user <パス> [引数]") };
            alt_hub::win::actions::run_via_explorer(p, args.get(2).map(String::as_str))
        }
        Some("stop") => {
            let n = stop_resident()?;
            println!("{}", if n == 0 { "常駐は動いていません" } else if ahubd_running() { "終了を頼みましたが、まだ動いています" } else { "常駐を終了しました" });
            Ok(())
        }
        Some("uninstall") => uninstall(),
        Some("config") => config_cmd(args.get(1).map(String::as_str)),
        Some("autostart") => autostart(args.get(1).map(String::as_str)),
        Some("status") => status(),
        Some("check-update") => {
            let c = alt_hub::update::check_now()?;
            let cur = env!("CARGO_PKG_VERSION");
            if alt_hub::update::is_newer(&c.latest, cur) {
                println!("新しい版 v{} があります（いまは v{}）：{}", c.latest, cur, alt_hub::update::RELEASES_PAGE);
            } else {
                println!("最新の版です（v{}。公開されている最新は v{}）", cur, c.latest);
            }
            Ok(())
        }
        Some("raw") => raw(&args),
        Some("light") => {
            // Try a lighting effect (RAM only) or give the lighting back: ahub light <機器> <種類> [#RRGGBB] [ms]
            use alt_hub::config::KeyLight;
            let (Some(sel), Some(kind)) = (args.get(1), args.get(2)) else {
                bail!("使い方: ahub light <機器> fixed|breathing|cycle|wave|ripple|off|release [#RRGGBB] [ミリ秒]")
            };
            cli_ghub_guard(&args)?;
            let color = args.iter().skip(3).find(|a| a.starts_with('#')).map(|h| {
                let v = u32::from_str_radix(h.trim_start_matches('#'), 16).unwrap_or(0xFFFFFF);
                [(v >> 16) as u8, (v >> 8) as u8, v as u8]
            }).unwrap_or([255, 255, 255]);
            let ms = args.iter().skip(3).find_map(|a| a.parse::<u16>().ok());
            let o = alt_hub::win::onboard_dev::open(sel)?;
            o.authorize()?;
            use alt_hub::win::lighting::Api;
            let api = if o.probe.features.iter().any(|f| f.id == "0x8071") { Api::Rgb } else { Api::Led };
            // Older lighting (ColorLedEffects): what the keyboard showed before the first change,
            // kept on disk until release puts it back.
            let saved_file = alt_hub::paths::home().join(format!("led-saved-{}.json", o.unit_id()));
            let light = match kind.as_str() {
                "release" => {
                    let saved: Vec<Vec<u8>> = std::fs::read_to_string(&saved_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                    alt_hub::win::lighting::release(&o, api, &saved)?;
                    let _ = std::fs::remove_file(&saved_file);
                    println!("ライトを本体の光り方に戻しました");
                    return Ok(());
                }
                "fixed" => KeyLight::Fixed { color },
                "off" => KeyLight::Off,
                "breathing" => KeyLight::Breathing { color, period_ms: ms.unwrap_or(5000) },
                "cycle" => KeyLight::Cycle { period_ms: ms.unwrap_or(8000) },
                "wave" => KeyLight::Wave { period_ms: ms.unwrap_or(4000), direction: 1 },
                "ripple" => KeyLight::Ripple { color },
                _ => bail!("種類は fixed|breathing|cycle|wave|ripple|off|release"),
            };
            let cl = if api == Api::Rgb { alt_hub::win::lighting::clusters(&o)? } else { alt_hub::win::lighting::led_zones(&o)? };
            if api == Api::Led && !saved_file.exists() {
                let saved = alt_hub::win::lighting::led_saved(&o, &cl)?;
                std::fs::write(&saved_file, serde_json::to_string(&saved)?)?;
            }
            for c in &cl {
                println!("クラスタ {}：{}", c.id, c.effects.iter().map(|(i, id)| format!("{}={:04X}", i, id)).collect::<Vec<_>>().join(" "));
            }
            alt_hub::win::lighting::show(&o, &cl, &light)?;
            println!("表示しました：{}（RAM だけ。release か USB の挿し直しで戻ります）", light.describe());
            Ok(())
        }
        Some("perkey") => {
            // Color keys one by one (RAM only): ahub perkey <機器> info | <下地 #RRGGBB> [番号=#RRGGBB ...]
            let (Some(sel), Some(what)) = (args.get(1), args.get(2)) else {
                bail!("使い方: ahub perkey <機器> info | <#RRGGBB> [番号=#RRGGBB ...]（番号は 10 進）")
            };
            if what != "info" {
                cli_ghub_guard(&args)?;
            }
            let o = alt_hub::win::onboard_dev::open(sel)?;
            o.authorize()?;
            let rgb = |h: &str| -> Result<[u8; 3]> {
                let v = u32::from_str_radix(h.trim_start_matches('#'), 16).map_err(|_| anyhow::anyhow!("色は #RRGGBB"))?;
                Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
            };
            // The older per-key lighting (G512): base color as an effect, keys on top.
            let has = |id: &str| o.probe.features.iter().any(|f| f.id == id);
            if !has("0x8081") {
                if !(has("0x8080") && has("0x8070")) {
                    bail!("この機器はキーごとの色に対応していません");
                }
                if what == "info" || what == "-" {
                    bail!("古いキーごとの照明（0x8080）では info と - は使えません。下地の色を #RRGGBB で指定してください");
                }
                let mut keys = vec![];
                for a in args.iter().skip(3) {
                    let (z, c) = a.split_once('=').ok_or_else(|| anyhow::anyhow!("番号=#RRGGBB の形で"))?;
                    keys.push((z.parse::<u8>()?, rgb(c)?));
                }
                let cl = alt_hub::win::lighting::led_zones(&o)?;
                // What it showed before, for `ahub light <機器> release` (as `light` keeps it).
                let saved_file = alt_hub::paths::home().join(format!("led-saved-{}.json", o.unit_id()));
                if !saved_file.exists() {
                    std::fs::write(&saved_file, serde_json::to_string(&alt_hub::win::lighting::led_saved(&o, &cl)?)?)?;
                }
                alt_hub::win::lighting::show_keys_v1(&o, &cl, rgb(what)?, &keys)?;
                println!("表示しました（RAM だけ。ahub light <機器> release で戻ります）");
                return Ok(());
            }
            let zones = alt_hub::win::lighting::key_zones(&o)?;
            if what == "info" {
                println!("{} 個：{:?}", zones.len(), zones);
                for (i, pg) in alt_hub::win::lighting::key_zone_pages(&o)?.iter().enumerate() {
                    println!("page {}: {}", i, pg.iter().map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join(" "));
                }
                return Ok(());
            }
            let rgb = |h: &str| -> Result<[u8; 3]> {
                let v = u32::from_str_radix(h.trim_start_matches('#'), 16).map_err(|_| anyhow::anyhow!("色は #RRGGBB"))?;
                Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
            };
            // "-": leave the other keys as they are (no fill).
            let (zones, base) = if what == "-" { (vec![], [0, 0, 0]) } else { (zones, rgb(what)?) };
            let mut keys = vec![];
            for a in args.iter().skip(3) {
                let (z, c) = a.split_once('=').ok_or_else(|| anyhow::anyhow!("番号=#RRGGBB の形で"))?;
                keys.push((z.parse::<u8>()?, rgb(c)?));
            }
            alt_hub::win::lighting::show_keys(&o, &zones, base, &keys)?;
            println!("表示しました（RAM だけ。ahub light <機器> release で戻ります）");
            Ok(())
        }
        Some("brightness") => {
            let Some(sel) = args.get(1) else { bail!("使い方: ahub brightness <機器> [0〜100]") };
            if args.get(2).is_some() {
                cli_ghub_guard(&args)?;
            }
            let o = alt_hub::win::onboard_dev::open(sel)?;
            o.authorize()?;
            let range = alt_hub::win::lighting::brightness_range(&o)?;
            println!("範囲 {}〜{}、いま {}", range.0, range.1, alt_hub::win::lighting::brightness(&o)?);
            if let Some(a) = args.get(2) {
                let p: u8 = a.parse().ok().filter(|p| *p <= 100).ok_or_else(|| anyhow::anyhow!("明るさは 0〜100 で指定してください"))?;
                alt_hub::win::lighting::set_brightness(&o, alt_hub::win::lighting::percent_of(range, p))?;
                println!("{} % にしました", p);
            }
            Ok(())
        }
        Some("analog") => {
            let Some(sel) = args.get(1) else { bail!("使い方: ahub analog <機器>") };
            // Only the changes write (files, layout, check and showing only read).
            // listen turns key-depth reports on and off on the keyboard, so it counts as a change.
            if matches!(args.get(2).map(String::as_str), Some("actuation" | "rt" | "restore" | "listen")) {
                cli_ghub_guard(&args)?;
            }
            let o = alt_hub::win::onboard_dev::open(sel)?;
            o.authorize()?;
            let mm = |a: Option<&String>| -> Result<u8> {
                let v: f32 = a.and_then(|x| x.parse().ok()).ok_or_else(|| anyhow::anyhow!("mm で指定してください（例 1.5）"))?;
                Ok((v * 10.0).round() as u8)
            };
            match args.get(2).map(String::as_str) {
                Some("files") => {
                    let (dir, files) = alt_hub::win::analog::dump(&o)?;
                    println!("dir {}", alt_hub::win::onboard_dev::to_hex(&dir[..dir.len().min(5 + 10 * dir.get(4).copied().unwrap_or(0) as usize)]));
                    for (en, data) in files {
                        print!("id {:02X} feature {:04X} flags {:02X} len {} sector {} crc {:08X}", en.id, en.feature, en.flags, en.len, en.sector, en.crc);
                        match data {
                            Ok(d) => println!(" ok={}
  {}", alt_hub::win::analog::crc32(&d) == en.crc, alt_hub::win::onboard_dev::to_hex(&d)),
                            Err(x) => println!(" 読めません: {:#}", x),
                        }
                    }
                    return Ok(());
                }
                Some("actuation") => {
                    let st = alt_hub::win::analog::stored(&o)?;
                    alt_hub::win::analog::set_actuation(&o, &st, mm(args.get(3))?)?;
                    println!("全キー {} の作動点を変えました（今だけ。restore か挿し直しで戻ります）", st.keys.len());
                    return Ok(());
                }
                Some("rt") => {
                    let st = alt_hub::win::analog::stored(&o)?;
                    let t = if args.get(3).map(String::as_str) == Some("off") { None } else { Some(mm(args.get(3))?) };
                    alt_hub::win::analog::set_rapid_trigger(&o, &st, t)?;
                    println!("ラピッドトリガーを{}（今だけ）", if t.is_some() { "変えました" } else { "切りました" });
                    return Ok(());
                }
                Some("restore") => {
                    let st = alt_hub::win::analog::stored(&o)?;
                    alt_hub::win::analog::restore(&o, &st)?;
                    println!("本体に保存された作動点とラピッドトリガーに戻しました");
                    return Ok(());
                }
                Some("layout") => {
                    let r = o.ch.call(o.devidx, alt_hub::win::hidpp::KEYBOARD_LAYOUT, 0, &[]).map_err(|e| anyhow::anyhow!("{:?}", e))?;
                    println!("{:02x?}", r);
                    return Ok(());
                }
                Some("listen") => {
                    let secs: u64 = args.get(3).and_then(|x| x.parse().ok()).unwrap_or(20);
                    println!("{} 秒のあいだ、押したキーの番号を表示します", secs);
                    alt_hub::win::analog::watch_keys(&o, secs * 1000, |k| {
                        println!("キー {:02x}", k);
                        false
                    })?;
                    return Ok(());
                }
                Some("check") => {
                    let st = alt_hub::win::analog::stored(&o)?;
                    println!("チェック値一致。キー {} 個、ラピッドトリガー {}、保存ファイル 作動点 {:?} / RT {:?}", st.keys.len(),
                        match st.rt_on { Some(true) => "オン", Some(false) => "オフ", None => "不明" }, st.actuation.map(|e| e.id), st.rapid_trigger.map(|e| e.id));
                    return Ok(());
                }
                _ => {}
            }
            let a = alt_hub::win::analog::read(&o)?;
            if let Some(t) = a.travel {
                println!("ストローク {:.1} mm", t as f64 / 10.0);
            }
            for f in &a.files {
                let mut hist = std::collections::BTreeMap::new();
                for (_, v) in &f.keys {
                    *hist.entry(*v).or_insert(0) += 1;
                }
                let h: Vec<String> = hist.iter().map(|(v, n)| format!("{:.1} mm × {}", *v as f64 / 10.0, n)).collect();
                println!("{}（ファイル {}）：{} キー — {}", f.kind, f.id, f.keys.len(), h.join("、"));
                if args.iter().any(|x| x == "--keys") {
                    println!("  {}", f.keys.iter().map(|(k, v)| format!("{:02x}:{}", k, v)).collect::<Vec<_>>().join(" "));
                }
            }
            Ok(())
        }
        _ => {
            println!("{}", HELP);
            Ok(())
        }
    }
}

fn load_or_starter() -> Result<config::Config> {
    let path = paths::config_file();
    Ok(if path.exists() || config::backup_path(&path).exists() {
        config::load(&path)?.config
    } else {
        config::starter()
    })
}

fn unregister(args: &[String]) -> Result<()> {
    let Some(target) = args.get(1) else { bail!("ahub unregister <パスまたは実行ファイル名>") };
    let t = config::normalize_path(target);
    let is_name_only = !t.contains('\\');
    let removed = config::edit(&paths::config_file(), |cfg| {
        // Rules that match: full path equal, or (for a bare file name) the file name of the rule.
        let matches = |a: &config::AppMatch| {
            let by_path = a.path.as_deref().map(config::normalize_path) == Some(t.clone());
            let by_name = is_name_only && a.file_name().as_deref() == Some(t.as_str());
            by_path || by_name
        };
        let hits: Vec<String> = cfg
            .profiles
            .iter()
            .flat_map(|p| p.apps.iter().filter(|a| matches(a)))
            .map(|a| a.path.clone().or(a.exe_name.clone()).unwrap_or_default())
            .collect();
        if hits.is_empty() {
            bail!("「{}」は登録されていません（`ahub profile list` で確認できます）", target);
        }
        if is_name_only && hits.len() > 1 {
            bail!("「{}」に当てはまる登録が複数あります。フルパスで指定してください：\n  {}", target, hits.join("\n  "));
        }
        for p in cfg.profiles.iter_mut() {
            p.apps.retain(|a| !matches(a));
        }
        Ok(hits.len())
    })?;
    println!("登録を外しました（{} 件）", removed);
    Ok(())
}

fn profile_cmd(args: &[String]) -> Result<()> {
    let path = paths::config_file();
    let arg = |i: usize| args.get(i).map(String::as_str);
    match arg(1) {
        Some("list") | None => {
            let cfg = load_or_starter()?;
            for p in &cfg.profiles {
                println!("{}（{}）{}", p.name, p.id, if p.default { " ［デスクトップ既定］" } else { "" });
                for a in &p.apps {
                    let target = a.path.as_deref().or(a.exe_name.as_deref()).unwrap_or("-");
                    let missing = a.path.as_deref().is_some_and(|x| !std::path::Path::new(x).exists());
                    println!("  - {}{}", target, if missing { "  ※このPCに見つからない" } else { "" });
                }
            }
        }
        Some("rename") => {
            let (Some(id), Some(name)) = (arg(2), arg(3)) else { bail!("ahub profile rename <id> <表示名>") };
            config::edit(&path, |cfg| config::rename_profile(cfg, id, name))?;
            println!("名前を変えました");
        }
        Some("move-device") => {
            let (Some(old), Some(new)) = (arg(2), arg(3)) else {
                bail!("ahub profile move-device <前の機器のユニット ID> <新しい機器のユニット ID>（ID は `ahub devices` で分かります）")
            };
            let n = config::edit(&path, |cfg| config::move_device(cfg, old, new))?;
            println!("{} 個のプロファイルで、{} の設定を {} へ移しました", n, old, new);
        }
        Some("copy") => {
            let (Some(from), Some(id), Some(name)) = (arg(2), arg(3), arg(4)) else {
                bail!("ahub profile copy <元id> <新id> <表示名>")
            };
            config::edit(&path, |cfg| config::duplicate_profile(cfg, from, id, name))?;
            println!("複製しました（アプリは `ahub register {}` で登録）", id);
        }
        Some("remove") => {
            let Some(id) = arg(2) else { bail!("ahub profile remove <id>") };
            let p = config::edit(&path, |cfg| config::remove_profile(cfg, id))?;
            println!("削除しました：{}（直前の版は profiles.json.bak）", p.name);
        }
        Some("export") => {
            let Some(out) = arg(2) else { bail!("ahub profile export <ファイル>") };
            let out = std::path::Path::new(out);
            if out.exists() {
                bail!("{} はすでにあります。上書きしません", out.display());
            }
            let cfg = load_or_starter()?;
            std::fs::write(out, serde_json::to_string_pretty(&cfg)? + "\n")?;
            println!("書き出しました：{}", out.display());
        }
        Some("import") => {
            let Some(src) = arg(2) else { bail!("ahub profile import <ファイル> [--yes]") };
            let new = config::read_for_import(std::path::Path::new(src))?;
            let apply = args.iter().any(|a| a == "--yes");
            // Compare and replace under the same lock, so the preview matches what is replaced.
            let changed = config::edit(&path, |cfg| {
                let d = config::diff(cfg, &new);
                if *cfg == new {
                    println!("今の設定と同じです");
                    return Ok(false);
                }
                println!("読み込むと次のように変わります：");
                for l in &d {
                    println!("  {}", l);
                }
                if d.is_empty() {
                    // Only what the PC learned about keyboards differs (not listed above).
                    println!("  Alt Hub が覚えたキーボードのキー番号だけが違います");
                }
                for (p, m) in config::missing_paths(&new) {
                    println!("  注意：「{}」の {} はこのPCにありません（あとで `ahub register` で登録し直せます）", p, m);
                }
                for (p, g, path, args, _) in config::run_actions(&new) {
                    println!(
                        "  起動の割り当て（無効の状態で読み込みます。設定画面で確かめてから有効にしてください）：「{}」の {} → {}{}",
                        p,
                        g,
                        path,
                        args.map(|a| format!(" {}", a)).unwrap_or_default()
                    );
                }
                if apply {
                    *cfg = new.clone();
                }
                Ok(apply)
            })?;
            if changed {
                println!("読み込みました（直前の版は profiles.json.bak）");
            } else if !apply {
                println!("まだ変更していません。よければ --yes を付けて実行してください");
            }
        }
        _ => bail!("ahub profile list|rename|copy|remove|export|import"),
    }
    Ok(())
}

fn parse_binding(s: &str) -> Result<alt_hub::onboard::Binding> {
    alt_hub::onboard::Binding::parse_spec(s).map_err(|m| anyhow::anyhow!(m))
}

fn onboard_cmd(args: &[String]) -> Result<()> {
    use alt_hub::onboard::{self as ob, Profile};
    use alt_hub::win::onboard_dev as dev;
    let arg = |i: usize| args.get(i).map(String::as_str);
    let yes = args.iter().any(|a| a == "--yes");
    let sel = arg(2).ok_or_else(|| anyhow::anyhow!("機器を指定してください（例：ahub onboard {} \"G502 HERO\"）", arg(1).unwrap_or("show")))?;
    let o = dev::open(sel)?;
    let inf = dev::info(&o)?;
    let mut protected = o.authorize().err().map(|e| e.to_string());
    // Spec: no writes while official G HUB may write too, unless explicitly allowed for a test.
    let writers = match alt_hub::win::ghub::writers_checked() {
        Ok(w) => w,
        Err(m) => {
            protected = protected.or(Some(m));
            vec![]
        }
    };
    if protected.is_none() && !writers.is_empty() && !allow_ghub() {
        protected = Some(format!(
            "{} が動いているため書き込みません（試験で承知のうえなら --allow-ghub）",
            writers.join("、")
        ));
    }
    match arg(1) {
        Some("show") => {
            println!(
                "{}（ユニットID {}）{}",
                o.name(),
                o.unit_id(),
                protected.as_deref().map(|p| format!(" — {}", p)).unwrap_or_default()
            );
            println!(
                "  モード {}・現在のプロファイル {}・プロファイル数 {}・ボタン {}・セクター {} バイト",
                match dev::mode(&o)? {
                    1 => "本体",
                    2 => "PC（ソフトウェア）",
                    _ => "?",
                },
                dev::current_profile(&o)?,
                inf.profile_count,
                inf.button_count,
                inf.sector_size
            );
            let factory = dev::factory_bindings(&o, &inf).unwrap_or_default();
            let dir = dev::read_sector(&o, 0, inf.sector_size)?;
            for (i, entry) in ob::parse_directory(&dir).iter().enumerate() {
                let data = dev::read_sector(&o, entry.sector, inf.sector_size)?;
                match Profile::parse(&data) {
                    Ok(p) => {
                        println!(
                            "\n  プロファイル {}（セクター 0x{:04X}{}）{}",
                            i + 1,
                            entry.sector,
                            if entry.enabled { "" } else { "・無効" },
                            if p.name.is_empty() { String::new() } else { format!("「{}」", p.name) }
                        );
                        println!(
                            "    DPI {:?}（既定 {}）・レポート {} ms",
                            p.dpi.iter().filter(|d| **d != 0 && **d != 0xFFFF).collect::<Vec<_>>(),
                            p.default_dpi_index,
                            p.report_rate_ms
                        );
                        for (b, bind) in p.buttons.iter().enumerate().take(inf.button_count as usize) {
                            match factory.get(b) {
                                Some(f) if f != bind => println!("    ボタン {:>2}: {}（出荷時：{}）", b, bind.describe(), f.describe()),
                                _ => println!("    ボタン {:>2}: {}", b, bind.describe()),
                            }
                        }
                    }
                    Err(m) => println!("\n  プロファイル {}（セクター 0x{:04X}）：{}", i + 1, entry.sector, m),
                }
            }
        }
        Some("dump") => {
            let d = dev::dump(&o)?;
            let path = dev::save_dump(&d)?;
            println!("保存しました：{}", path.display());
            for p in &d.profiles {
                println!("  セクター 0x{:04X} CRC {}", p.sector, if p.crc_ok { "一致" } else { "不一致" });
            }
        }
        Some("set-button") => {
            // ahub onboard set-button <機器> <プロファイル番号> <ボタン番号> <割り当て> [--yes]
            let (Some(pn), Some(bn), Some(b)) = (arg(3), arg(4), arg(5)) else {
                bail!("ahub onboard set-button <機器> <プロファイル番号> <ボタン番号> <割り当て（例 Ctrl+W, back, dpi-cycle）> [--yes]")
            };
            if let Some(p) = protected {
                bail!(p);
            }
            let pn: usize = pn.parse()?;
            let bn: usize = bn.parse()?;
            if bn >= inf.button_count as usize {
                bail!("ボタン番号は 0〜{} です", inf.button_count.saturating_sub(1));
            }
            let binding = parse_binding(b)?;
            if let Some(why) = dev::write_blocker(&o, &inf) {
                bail!(why);
            }
            let _lock = dev::lock_device(&o)?;
            let entry = dev::read_directory(&o, &inf)?
                .get(pn.wrapping_sub(1))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("プロファイル {} はありません", pn))?;
            let before = dev::read_sector(&o, entry.sector, inf.sector_size)?;
            let old = Profile::parse(&before).map_err(|m| anyhow::anyhow!(m))?.buttons[bn].describe();
            let after = ob::patch_button(&before, bn, false, &binding).map_err(|m| anyhow::anyhow!(m))?;
            println!("プロファイル {} のボタン {}：{} → {}", pn, bn, old, binding.describe());
            if !yes {
                println!("まだ書き込んでいません。よければ --yes を付けて実行してください");
                return Ok(());
            }
            let path = dev::save_dump(&dev::dump(&o)?)?;
            println!("書き込む前のバックアップ：{}", path.display());
            dev::write_profile_sector(&o, entry.sector, &after)?;
            println!("書き込み、読み戻して一致を確認しました");
        }
        Some("set-led") => {
            // ahub onboard set-led <機器> <プロファイル番号> <ライト番号 0/1> <光り方 JSON> [--yes]
            let (Some(pn), Some(ln), Some(js)) = (arg(3), arg(4), arg(5)) else {
                bail!("ahub onboard set-led <機器> <プロファイル番号> <ライト番号> '{{\"type\":\"fixed\",\"color\":[255,128,0]}}' [--yes]")
            };
            if let Some(p) = protected {
                bail!(p);
            }
            let (pn, ln): (usize, usize) = (pn.parse()?, ln.parse()?);
            let led: ob::Led = serde_json::from_str(js)?;
            if dev::g_keys_only(&inf, o.probe.device_type.as_deref()) {
                bail!("形式 4（キーボード）の本体プロファイルは、G キーの割り当てだけを書き込みます");
            }
            if let Some(why) = dev::write_blocker(&o, &inf) {
                bail!(why);
            }
            let _lock = dev::lock_device(&o)?;
            let entry = dev::read_directory(&o, &inf)?
                .get(pn.wrapping_sub(1))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("プロファイル {} はありません", pn))?;
            let before = dev::read_sector(&o, entry.sector, inf.sector_size)?;
            let after = ob::patch_led(&before, ln, &led).map_err(|m| anyhow::anyhow!(m))?;
            println!("プロファイル {} のライト {}：{:?} → {:?}", pn, ln, ob::leds(&before).get(ln), led);
            if !yes {
                println!("まだ書き込んでいません。よければ --yes を付けて実行してください");
                return Ok(());
            }
            if after != before {
                let path = dev::save_dump(&dev::dump(&o)?)?;
                println!("書き込む前のバックアップ：{}", path.display());
                dev::write_profile_sector(&o, entry.sector, &after)?;
            }
            println!("書き込み、読み戻して一致を確認しました");
        }
        Some("migrate") => {
            // ahub onboard migrate <新しい機器> <プロファイル番号> <バックアップ> <元のプロファイル番号> [--basic] [--no-dpi] [--yes]
            let (Some(pn), Some(file), Some(spn)) = (arg(3), arg(4), arg(5)) else {
                bail!("ahub onboard migrate <新しい機器> <プロファイル番号> <前のマウスのバックアップ> <元のプロファイル番号> [--basic] [--no-dpi] [--yes]")
            };
            if let Some(p) = protected {
                bail!(p);
            }
            let (pn, spn): (usize, usize) = (pn.parse()?, spn.parse()?);
            if o.probe.device_type.as_deref() != Some("マウス") {
                bail!("移す先はマウスだけです");
            }
            let d: dev::Dump = serde_json::from_str(&std::fs::read_to_string(file)?)?;
            let src = d.profiles.get(spn.wrapping_sub(1)).ok_or_else(|| anyhow::anyhow!("バックアップにプロファイル {} はありません", spn))?;
            let src = dev::from_hex(&src.hex)?;
            if let Some(why) = dev::migrate_source_blocker(&d.info, d.kind.as_deref(), false) {
                bail!(why);
            }
            if let Some(why) = dev::write_blocker(&o, &inf) {
                bail!(why);
            }
            let _lock = dev::lock_device(&o)?;
            let entry = dev::read_directory(&o, &inf)?
                .get(pn.wrapping_sub(1))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("プロファイル {} はありません", pn))?;
            let before = dev::read_sector(&o, entry.sector, inf.sector_size)?;
            let basic = args.iter().any(|a| a == "--basic");
            let dpi = !args.iter().any(|a| a == "--no-dpi");
            let plan = ob::migrate(&src, &before, d.info.button_count as usize, inf.button_count as usize, basic, dpi)
                .map_err(|m| anyhow::anyhow!(m))?;
            let (after, rows) = (plan.sector, plan.rows);
            println!("{} のプロファイル {} → {} のプロファイル {}", d.device_name, spn, o.name(), pn);
            for r in &rows {
                let layer = if r.shift { "G シフト中の" } else { "" };
                match &r.skipped {
                    Some(why) => println!("  {}ボタン {:>2}：{}（そのまま：{}）", layer, r.button, r.before, why),
                    // Unchanged G-shift rows are left out to keep the list short.
                    None if !r.changed && r.shift => {}
                    None if !r.changed => println!("  ボタン {:>2}：{}（同じ）", r.button, r.before),
                    None => println!("  {}ボタン {:>2}：{} → {}", layer, r.button, r.before, r.after),
                }
            }
            if !plan.dpi_after.is_empty() {
                println!("  DPI：{} → {}", plan.dpi_before, plan.dpi_after);
            }
            if after == before {
                println!("変わるところはありません");
                return Ok(());
            }
            if !yes {
                println!("まだ書き込んでいません。よければ --yes を付けて実行してください");
                return Ok(());
            }
            let path = dev::save_dump(&dev::dump(&o)?)?;
            println!("書き込む前のバックアップ：{}", path.display());
            dev::write_profile_sector(&o, entry.sector, &after)?;
            println!("書き込み、読み戻して一致を確認しました");
        }
        Some("select") => {
            let n: u16 = arg(3).ok_or_else(|| anyhow::anyhow!("プロファイル番号を指定してください"))?.parse()?;
            if let Some(p) = protected {
                bail!(p);
            }
            dev::set_current_profile(&o, n)?;
            println!("プロファイル {} にしました（読み戻しで確認）", n);
        }
        Some("mode") => {
            let m = match arg(3) {
                Some("onboard") | Some("本体") => 1,
                Some("host") | Some("pc") => 2,
                _ => bail!("ahub onboard mode <機器> onboard|host"),
            };
            if let Some(p) = protected {
                bail!(p);
            }
            dev::set_mode(&o, m)?;
            println!("モードを {} にしました（読み戻しで確認）", if m == 1 { "本体" } else { "PC" });
        }
        Some("restore") => {
            let file = arg(3).ok_or_else(|| anyhow::anyhow!("バックアップのファイルを指定してください"))?;
            if let Some(p) = protected {
                bail!(p);
            }
            let d: dev::Dump = serde_json::from_str(&std::fs::read_to_string(file)?)?;
            if !yes {
                println!("{} のセクター {} 個を書き戻します。よければ --yes を付けて実行してください", d.device_name, d.profiles.len());
                return Ok(());
            }
            let _lock = dev::lock_device(&o)?;
            // Keep the current contents too, so the restore itself can be undone.
            let path = dev::save_dump(&dev::dump(&o)?)?;
            println!("戻す前のバックアップ：{}", path.display());
            let r = dev::restore(&o, &d, false)?;
            println!("プロファイル {} 個とマクロ {} 個を書き戻し、読み戻して一致を確認しました", r.profiles, r.macros);
            if let Some(n) = r.note() {
                println!("{}", n);
            }
        }
        _ => bail!("ahub onboard show|dump|set-button|select|mode|restore <機器> ..."),
    }
    Ok(())
}

fn bin_dir() -> std::path::PathBuf {
    paths::home().join("bin")
}

/// Send a command to the running resident ("pin <id>", "auto", "reload"). Ok(true) = done
/// with a note (the status says what).
fn send_remote(cmd: &str) -> Result<bool> {
    let result = alt_hub::win::remote::send(cmd)?;
    if result == 0 {
        if cmd == "reload" {
            bail!("設定に問題があるため、常駐は前の設定のまま動いています（`ahub config check` で確認できます）");
        }
        bail!("常駐が受け付けませんでした（プロファイルの id が違う可能性があります。`ahub profile list` で確認できます）");
    }
    Ok(result == 2)
}

/// Ask every running ahubd to quit cleanly (it hands diverted keys back on the way out).
fn stop_resident() -> Result<usize> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, PostMessageW, WM_CLOSE};
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, &mut buf);
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == "AltHubTray" {
            v.push(h);
        }
        BOOL(1)
    }
    let mut found: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
        for h in &found {
            let _ = PostMessageW(*h, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    // Wait for the processes to go away (the resident finishes a write under way first).
    for _ in 0..200 {
        if !ahubd_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(found.len())
}

/// A process of this name runs in this Windows session (another user's Alt Hub is not ours
/// to stop or wait for).
fn running_here(name: &str) -> bool {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let session = |pid: u32| {
        let mut s = 0u32;
        unsafe { ProcessIdToSessionId(pid, &mut s) }.ok().map(|_| s)
    };
    let own = session(std::process::id());
    alt_hub::win::foreground::processes()
        .into_iter()
        .any(|(pid, n)| n.eq_ignore_ascii_case(name) && (own.is_none() || session(pid) == own))
}

/// Before a write from the command line: not while G HUB may write too (unless a test says
/// --allow-ghub), and not when that cannot be checked.
fn cli_ghub_guard(_args: &[String]) -> Result<()> {
    if allow_ghub() {
        return Ok(());
    }
    let writers = alt_hub::win::ghub::writers_checked().map_err(|m| anyhow::anyhow!(m))?;
    if !writers.is_empty() {
        bail!("G HUB（{}）が動いているため書き込みません（試験で承知のうえなら --allow-ghub）", writers.join("、"));
    }
    Ok(())
}

static ALLOW_GHUB: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn allow_ghub() -> bool {
    ALLOW_GHUB.load(std::sync::atomic::Ordering::Relaxed)
}

fn ahubd_running() -> bool {
    running_here("ahubd.exe")
}

/// Put the new programs in place all together, or not at all. Each is copied next to its
/// target under a temporary name first; then the old files are renamed aside (a running
/// program can be renamed, not overwritten) and the new ones take their names. A failure
/// puts the old files back.
fn replace_binaries(src_dir: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    let stamp = alt_hub::status::unix_ms();
    let new_name = |n: &str| dst.join(format!("{}.new", n));
    let old_name = |n: &str| dst.join(format!("{}.old-{}", n, stamp));
    for name in BINARIES {
        if let Err(e) = std::fs::copy(src_dir.join(name), new_name(name)) {
            for n in BINARIES {
                let _ = std::fs::remove_file(new_name(n));
            }
            bail!("{} をコピーできませんでした：{}", name, e);
        }
    }
    let mut moved: Vec<&str> = vec![];
    let mut placed: Vec<&str> = vec![];
    let result = (|| -> Result<()> {
        for name in BINARIES {
            if dst.join(name).exists() {
                std::fs::rename(dst.join(name), old_name(name)).map_err(|e| anyhow::anyhow!("{} を入れ替えられませんでした：{}", name, e))?;
                moved.push(name);
            }
            std::fs::rename(new_name(name), dst.join(name)).map_err(|e| anyhow::anyhow!("{} を置けませんでした：{}", name, e))?;
            placed.push(name);
        }
        Ok(())
    })();
    if let Err(e) = result {
        for name in placed {
            let _ = std::fs::remove_file(dst.join(name));
        }
        for name in moved {
            let _ = std::fs::rename(old_name(name), dst.join(name));
        }
        for n in BINARIES {
            let _ = std::fs::remove_file(new_name(n));
        }
        return Err(e.context("前の版のままにしました"));
    }
    remove_old_binaries(dst);
    Ok(())
}

/// Old programs renamed aside by an update; one still running stays until the next time.
fn remove_old_binaries(dst: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dst) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if BINARIES.iter().any(|b| n.starts_with(&format!("{}.old-", b))) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

const BINARIES: [&str; 3] = ["ahub.exe", "ahubd.exe", "ahub-ui.exe"];

fn install() -> Result<()> {
    // The text lives here, not in install.cmd: cmd misreads a batch file with UTF-8 text after
    // `chcp 65001` on some PCs, while this program writes to the console in UTF-16.
    println!("Alt Hub をインストールします。");
    println!("公式の G HUB が動いていると、Alt Hub は機器に書き込みません。先に G HUB を終了してください。");
    println!();
    let here = std::env::current_exe()?;
    let src_dir = here.parent().ok_or_else(|| anyhow::anyhow!("実行ファイルの場所が分かりません"))?;
    let dst = bin_dir();
    if src_dir == dst {
        bail!("すでにインストール先から実行しています");
    }
    for name in BINARIES {
        if !src_dir.join(name).exists() {
            bail!("{} がありません。先に cargo build --release してください", src_dir.join(name).display());
        }
    }
    // An update keeps the sign-in choice; a first installation starts at sign-in.
    let first = !dst.join("ahubd.exe").exists();
    let was_running = ahubd_running();
    if was_running {
        stop_resident()?;
        if ahubd_running() {
            bail!("常駐を止められませんでした。トレイの「Alt Hub を終了」で止めてから実行してください");
        }
        println!("常駐をいったん止めました");
    }
    let ui_open = running_here("ahub-ui.exe");
    std::fs::create_dir_all(&dst)?;
    if let Err(e) = replace_binaries(src_dir, &dst) {
        // Nothing changed: the old resident comes back.
        if was_running {
            let _ = alt_hub::win::autostart::start_resident(&dst.join("ahubd.exe"));
        }
        return Err(e);
    }
    // The first settings, under the same lock as every other edit.
    // A settings file that cannot be read is not a reason to leave the resident stopped.
    if let Err(e) = config::edit(&paths::config_file(), |_| Ok(())) {
        println!("（設定ファイルを確かめられませんでした：{:#}）", e);
    }
    use alt_hub::win::autostart as a;
    // With the administrator task, its copy in Program Files is updated too (one prompt) and
    // the task starts the resident (no Startup shortcut).
    // If Task Scheduler cannot be asked, install the ordinary way (a leftover task would only
    // start a second resident, which quits by itself).
    let admin = a::admin_enabled().unwrap_or_else(|e| {
        println!("（{:#}。ふつうの権限で入れます）", e);
        false
    });
    let keep_startup = first || a::is_enabled().unwrap_or(true);
    let lnk = if admin || !keep_startup { None } else { Some(a::enable(&dst.join("ahubd.exe"))?) };
    let menu = a::add_start_menu(&dst.join("ahub-ui.exe"))?;
    if admin {
        println!("管理者として動かす設定のため、{} も新しくします（確認が出ます）", a::admin_dir()?.display());
        // The program the user started goes behind the prompt (not the copy in the user's
        // folder), with the SHA-256 of the resident it brought, checked after placing it.
        let hash = a::file_sha256(&src_dir.join("ahubd.exe"))?;
        let tool = a::file_sha256(&here)?;
        if let Err(e) = a::run_elevated(&here, &format!("admin-apply on \"{}\" {} {}", dst.display(), hash, tool)) {
            // Declined: the task and its old copy are still there; start that one again.
            let _ = a::start_resident(&dst.join("ahubd.exe"));
            return Err(e.context("管理者として動かす分は前の版のままです"));
        }
    }
    a::start_resident(&dst.join("ahubd.exe"))?;
    println!("インストールしました：{}", dst.display());
    match lnk {
        Some(l) => println!("自動起動：{}", l.display()),
        None if admin => println!("自動起動：タスク {}（管理者として）", a::admin_task_name()),
        None => println!("自動起動：オフのまま（設定画面の「全体の設定」で変えられます）"),
    }
    println!("スタートメニュー：{}", menu.display());
    println!("常駐を起動しました。設定はスタートメニューの「Alt Hub」か、トレイのアイコンから開けます");
    if ui_open {
        println!("設定画面は前の版のまま開いています。閉じてから開き直してください");
    }
    Ok(())
}

fn uninstall() -> Result<()> {
    println!("Alt Hub をアンインストールします。設定とバックアップは残ります。");
    println!();
    let dst = bin_dir();
    if ahubd_running() {
        stop_resident()?;
        if ahubd_running() {
            bail!("常駐を止められませんでした。トレイの「Alt Hub を終了」で止めてから実行してください");
        }
    }
    // The administrator task first: if it cannot go, nothing else is removed (retry later).
    if alt_hub::win::autostart::admin_enabled()? {
        let me = alt_hub::win::autostart::elevation_program(&std::env::current_exe()?);
        alt_hub::win::autostart::run_elevated(&me, "admin-apply off")
            .map_err(|e| anyhow::anyhow!("管理者として起動するタスクを外せないため、アンインストールをやめました：{:#}", e))?;
        println!("管理者として起動するタスクを外しました");
    }
    if alt_hub::win::autostart::disable()? {
        println!("自動起動を外しました");
    }
    if alt_hub::win::autostart::remove_start_menu()? {
        println!("スタートメニューから外しました");
    }
    if dst.exists() {
        let me = std::env::current_exe()?;
        let mut left = Vec::new();
        for name in BINARIES {
            let f = dst.join(name);
            if !f.exists() {
                continue;
            }
            if me == f {
                left.push(f);
            } else if let Err(e) = std::fs::remove_file(&f) {
                println!("{} を消せませんでした（{}）。設定画面を閉じてからもう一度実行してください", f.display(), e);
                left.push(f);
            }
        }
        if left.is_empty() {
            let _ = std::fs::remove_dir(&dst);
            println!("{} を片付けました（設定とバックアップは残しています）", dst.display());
        } else {
            println!(
                "{} が残っています。手で消してください（設定とバックアップは残しています）",
                left.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("、")
            );
        }
    }
    Ok(())
}
fn devices(probe: bool, json: bool) -> Result<()> {
    use alt_hub::win::{camera, hid, lamparray};
    let usb = hid::list(probe)?;
    let cams = camera::list().unwrap_or_else(|e| {
        eprintln!("カメラを列挙できません: {:#}", e);
        vec![]
    });
    let lamps = lamparray::list().unwrap_or_else(|e| {
        eprintln!("LampArray を列挙できません: {:#}", e);
        vec![]
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "hid": usb, "cameras": cams, "lamp_arrays": lamps }))?
        );
        return Ok(());
    }
    println!("== HID（ロジクール）==");
    for d in &usb {
        println!(
            "\n[{}] {}{}{}",
            d.key,
            d.known_as.unwrap_or(&d.product),
            if d.is_receiver { "（レシーバー）" } else { "" },
            if d.is_virtual { "（仮想）" } else { "" }
        );
        if d.protected {
            println!("  保護中：この機器には触らない（protect.json で指定）");
        }
        let mut roles: Vec<_> = d.interfaces.iter().map(|i| format!("MI_{:02} {}", i.interface, i.role)).collect();
        roles.sort();
        roles.dedup();
        println!("  インターフェース: {}", roles.join(" / "));
        if let Some(n) = &d.probe_note {
            println!("  HID++: {}", n);
        }
        for p in &d.hidpp {
            let ix = if p.device_index == 0xFF { "直結".to_string() } else { format!("スロット{}", p.device_index) };
            println!(
                "  HID++ {} {} — {}{}",
                ix,
                p.protocol.as_deref().unwrap_or("?"),
                p.name.as_deref().unwrap_or("(名前なし)"),
                p.device_type.as_deref().map(|t| format!("（{}）", t)).unwrap_or_default()
            );
            if let Some(u) = &p.unit_id {
                println!(
                    "    ユニットID {}  モデル {}  シリアル {}",
                    u,
                    p.model_ids.join(","),
                    p.serial.as_deref().unwrap_or("-")
                );
            }
            for f in &p.firmware {
                println!("    {}", f);
            }
            if let Some(b) = &p.battery {
                println!("    電池 {}", b);
            }
            if let Some(v) = &p.dpi {
                println!("    DPI {}", v);
            }
            if let Some(v) = &p.report_rate {
                println!("    レポートレート {}", v);
            }
            println!("    機能 {} 個:", p.features.len());
            for f in &p.features {
                println!(
                    "      #{:<2} {} {:<28} v{}{}",
                    f.index,
                    f.id,
                    f.name,
                    f.version,
                    if f.flags.is_empty() { String::new() } else { format!(" [{}]", f.flags.join(",")) }
                );
            }
            for e in &p.errors {
                println!("    ! {}", e);
            }
        }
    }
    println!("\n== カメラ ==");
    for c in &cams {
        println!("\n{}{}", c.name, c.note.as_deref().map(|n| format!("  ※{}", n)).unwrap_or_default());
        for k in &c.controls {
            println!(
                "  {:<10} 範囲 {}〜{}（刻み {}、既定 {}）現在 {} {}{}",
                k.name,
                k.min,
                k.max,
                k.step,
                k.default,
                k.current.map(|v| v.to_string()).unwrap_or("-".into()),
                k.mode.unwrap_or(""),
                match (k.supports_auto, k.supports_manual) {
                    (true, true) => "［自動/手動］",
                    (true, false) => "［自動のみ］",
                    (false, true) => "［手動のみ］",
                    _ => "",
                }
            );
        }
    }
    println!("\n== Windows ダイナミック ライティング（LampArray）==");
    println!("（名前だけ。機器を開くと本体と通信するため、どれも開きません）");
    if lamps.is_empty() {
        println!("（なし）");
    }
    for l in &lamps {
        println!("{}", l.name);
    }
    Ok(())
}

fn ghub(json: bool) -> Result<()> {
    let r = alt_hub::win::ghub::report();
    if json {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(());
    }
    println!("== 公式 G HUB の部品 ==");
    if r.processes.is_empty() {
        println!("プロセス: なし");
    }
    for (pid, n) in &r.processes {
        println!("プロセス: {} (PID {})", n, pid);
    }
    match &r.service {
        Some(s) => println!("サービス: {}  {}・起動 {}", s.name, s.state, s.start_type),
        None => println!("サービス: なし"),
    }
    for (n, v) in &r.run_entries {
        println!("ログオン時の起動: {} = {}", n, v);
    }
    let w = r.writers();
    if w.is_empty() {
        println!("\n判定: 設定を書き込みうる G HUB のプロセスは動いていない");
    } else {
        println!("\n判定: {} が動作中 → 代替アプリは機器への書込みを止める", w.join("、"));
    }
    Ok(())
}

fn load_config() -> Result<config::Config> {
    let path = paths::config_file();
    if !path.exists() {
        println!("（{} がないため、初期設定で判定します。`ahub config init` で作れます）", path.display());
        return Ok(config::starter());
    }
    let l = config::load(&path)?;
    if let Some(w) = l.warning {
        println!("警告: {}", w);
    }
    Ok(l.config)
}

fn foreground(watch: bool) -> Result<()> {
    use alt_hub::win::foreground as fg;
    let cfg = load_config()?;
    let own = std::process::id();
    let show = move |f: &resolve::Foreground, prev: Option<&resolve::Decision>| -> resolve::Decision {
        let d = resolve::resolve(&cfg, f, prev, None);
        let name = cfg.profile(&d.profile_id).map(|p| p.name.as_str()).unwrap_or("?");
        println!(
            "{:?} pid={} {} [{}] → {}（{}）{}",
            f.kind,
            f.pid,
            f.exe_path.as_deref().or(f.exe_name.as_deref()).unwrap_or("-"),
            f.window_class.as_deref().unwrap_or("-"),
            name,
            d.reason.describe(),
            f.note.as_deref().map(|n| format!("  ※{}", n)).unwrap_or_default()
        );
        d
    };
    let first = fg::current(own);
    let d = show(&first, None);
    if !watch {
        return Ok(());
    }
    println!("前面の変化を監視中（Ctrl+C で終了）");
    let mut prev = Some(d);
    fg::install_hook(Box::new(move |hwnd, _t| {
        let f = fg::describe(hwnd, own);
        prev = Some(show(&f, prev.as_ref()));
    }))?;
    message_loop();
    Ok(())
}

fn message_loop() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, TranslateMessage, MSG};
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn opt<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn register(args: &[String]) -> Result<()> {
    use alt_hub::resolve::{ForegroundKind, PathSource};
    use alt_hub::win::foreground as fg;
    let id = match args.get(1) {
        Some(id) if !id.starts_with("--") => id.as_str(),
        _ => bail!("ahub register <プロファイルid> [--name 表示名] [--delay 秒]"),
    };
    let delay: u64 = opt(args, "--delay").map(str::parse).transpose()?.unwrap_or(5);
    for left in (1..=delay).rev() {
        println!("{} 秒後に前面のアプリを登録します。登録したいアプリをクリックしてください…", left);
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let f = fg::current(std::process::id());
    if f.kind != ForegroundKind::App {
        bail!(
            "前面がふつうのアプリではありません（{:?}：{}）。もう一度試してください",
            f.kind,
            f.exe_name.as_deref().or(f.note.as_deref()).unwrap_or("-")
        );
    }
    let app = match f.path_source {
        PathSource::ImageName => config::AppMatch { path: f.exe_path.clone(), label: f.exe_name.clone(), ..Default::default() },
        _ => {
            println!("注意: パスを読めないため、実行ファイル名だけで登録します");
            config::AppMatch { exe_name: f.exe_name.clone(), label: f.exe_name.clone(), ..Default::default() }
        }
    };
    let name = config::edit(&paths::config_file(), |cfg| {
        config::register_app(cfg, id, opt(args, "--name"), app)?;
        Ok(cfg.profile(id).map(|p| p.name.clone()).unwrap_or_default())
    })?;
    println!(
        "登録しました: {} → プロファイル「{}」（{}）",
        f.exe_path.as_deref().or(f.exe_name.as_deref()).unwrap_or("-"),
        name,
        id
    );
    Ok(())
}

fn windows_list() -> Result<()> {
    use alt_hub::resolve::PathSource;
    let cfg = load_config()?;
    let mut apps = alt_hub::win::foreground::visible_apps(std::process::id());
    apps.sort_by_key(|f| f.exe_name.clone().unwrap_or_default().to_lowercase());
    for f in &apps {
        let d = resolve::resolve(&cfg, f, None, None);
        let name = cfg.profile(&d.profile_id).map(|p| p.name.as_str()).unwrap_or("?");
        let how = match f.path_source {
            PathSource::ImageName => "パス可",
            PathSource::Snapshot => "名前のみ",
            PathSource::None => "読めない",
        };
        println!(
            "[{}] {:?} {} → {}",
            how,
            f.kind,
            f.exe_path.as_deref().or(f.exe_name.as_deref()).unwrap_or("-"),
            name
        );
    }
    Ok(())
}

fn config_cmd(sub: Option<&str>) -> Result<()> {
    let path = paths::config_file();
    match sub {
        Some("init") => {
            if path.exists() || config::backup_path(&path).exists() {
                bail!("{} はすでにあります。上書きしません", path.display());
            }
            // Created under the edit lock: a first save by the window meanwhile is kept.
            config::edit(&path, |_| Ok(()))?;
            println!("作成しました: {}", path.display());
            println!("アプリは `ahub register <id>` で、前面のウィンドウから登録できます");
        }
        Some("show") => {
            let l = config::load(&path)?;
            if let Some(w) = l.warning {
                println!("警告: {}", w);
            }
            println!("{}", serde_json::to_string_pretty(&l.config)?);
        }
        Some("check") => {
            let l = config::load(&path)?;
            let issues = l.config.validate();
            if issues.is_empty() {
                println!("問題なし（プロファイル {} 個）", l.config.profiles.len());
            }
            for i in issues {
                println!("問題: {}", i.message);
            }
            for p in &l.config.profiles {
                for a in &p.apps {
                    if let Some(ap) = &a.path {
                        if !std::path::Path::new(ap).exists() {
                            println!("注意: 「{}」の {} が見つかりません", p.name, ap);
                        }
                    }
                }
            }
        }
        _ => bail!("ahub config init|show|check"),
    }
    Ok(())
}

/// "on" / "off" after `ahub autostart admin`.
fn args_admin_switch() -> Result<bool> {
    match std::env::args().nth(3).as_deref() {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        _ => bail!("ahub autostart admin on|off"),
    }
}

fn autostart(sub: Option<&str>) -> Result<()> {
    use alt_hub::win::autostart as a;
    match sub {
        Some("enable") => {
            let exe = std::env::current_exe()?.with_file_name("ahubd.exe");
            if !exe.exists() {
                bail!("{} がありません。先にビルドしてください", exe.display());
            }
            let lnk = a::enable(&exe)?;
            println!("登録しました: {} → {}", lnk.display(), exe.display());
        }
        Some("disable") => {
            if a::disable()? {
                println!("解除しました");
            } else {
                println!("登録されていません");
            }
        }
        Some("admin") => {
            let on = args_admin_switch()?;
            let bin = bin_dir();
            let exe = bin.join("ahubd.exe");
            if !exe.exists() || !bin.join("ahub.exe").exists() {
                bail!("先に ahub install でインストールしてください（{} がありません）", exe.display());
            }
            if on && !a::can_be_admin() {
                bail!("この Windows アカウントは管理者ではないため、管理者として動かせません");
            }
            // The Program Files copy may be running: stop the resident before touching it.
            let was_running = ahubd_running();
            if was_running {
                stop_resident()?;
                if ahubd_running() {
                    bail!("常駐を止められませんでした。トレイの「Alt Hub を終了」で止めてから、もう一度切り替えてください");
                }
            }
            let r = if on {
                let prog = a::elevation_program(&bin.join("ahub.exe"));
                a::file_sha256(&bin.join("ahubd.exe"))
                    .and_then(|h| Ok((h, a::file_sha256(&prog)?)))
                    .and_then(|(h, t)| a::run_elevated(&prog, &format!("admin-apply on \"{}\" {} {}", bin.display(), h, t)))
                    .and_then(|_| a::disable().map(|_| ()))
            } else if a::admin_enabled()? {
                // The shortcut first: if removing the task fails, logon still starts the resident.
                a::enable(&exe).and_then(|_| a::run_elevated(&a::elevation_program(&bin.join("ahub.exe")), "admin-apply off"))
            } else {
                a::enable(&exe).map(|_| ())
            };
            // Started again either way, as whatever the setting now is.
            let started = a::start_resident(&exe);
            r?;
            started?;
            println!("{}", if on { "常駐を管理者として起動し直しました。ログオンのときも管理者として起動します" } else { "常駐をふつうの権限で起動し直しました" });
        }
        Some("status") | None => {
            println!(
                "{}: {}",
                a::shortcut_path()?.display(),
                if a::is_enabled()? { "登録済み" } else { "未登録" }
            );
            println!(
                "管理者として起動するタスク {}: {}",
                a::admin_task_name(),
                match a::admin_enabled() { Ok(true) => "あり".to_string(), Ok(false) => "なし".into(), Err(e) => e.to_string() }
            );
        }
        _ => bail!("ahub autostart enable|disable|status|admin on|off"),
    }
    Ok(())
}

fn status() -> Result<()> {
    let path = paths::status_file();
    let text = std::fs::read_to_string(&path).map_err(|_| anyhow::anyhow!("{} がありません（常駐していない？）", path.display()))?;
    let s: Status = serde_json::from_str(&text)?;
    let alive = alt_hub::win::foreground::processes().iter().any(|(p, n)| *p == s.pid && n.eq_ignore_ascii_case("ahubd.exe"));
    println!("常駐: PID {} {}", s.pid, if alive { "動作中" } else { "（停止している）" });
    println!("プロファイル: {}{}", s.profile_name, if s.pinned.is_some() { "（固定）" } else { "（自動）" });
    println!("理由: {}", s.reason);
    println!("世代: {}", s.generation);
    if let Some(l) = &s.latency {
        println!(
            "前面の変化→判定: 中央値 {:.2} ms / 95% {:.2} ms / 最大 {:.2} ms（{} 回）",
            l.p50_ms, l.p95_ms, l.max_ms, l.samples
        );
    }
    if s.ghub_running.is_empty() {
        println!("G HUB: 書込みしうるプロセスなし");
    } else {
        println!("G HUB: {} が動作中", s.ghub_running.join("、"));
    }
    for d in &s.devices {
        println!("機器: {} [{}] {} — {}", d.name, d.key, d.connection, d.apply.label());
    }
    if let Some(w) = &s.config_warning {
        println!("設定の警告: {}", w);
    }
    Ok(())
}

/// Developer tool: one HID++ request, `ahub raw <機器> <feature hex> <fn> [params hex]`.
/// Goes through the same authorization as every write (protected devices are refused).
fn raw(args: &[String]) -> Result<()> {
    use alt_hub::win::onboard_dev as dev;
    let (Some(sel), Some(f), Some(func)) = (args.get(1), args.get(2), args.get(3)) else {
        bail!("使い方: ahub raw <機器> <feature 16進> <関数番号> [引数 16進]");
    };
    let feature = u16::from_str_radix(f.trim_start_matches("0x"), 16)?;
    let func: u8 = func.parse()?;
    let hex = args.get(4).filter(|a| !a.starts_with("--")).cloned().unwrap_or_default();
    let params = dev::from_hex(&hex.replace(' ', ""))?;
    // Only lighting may be changed from here: onboard memory and G keys go through the checked
    // commands (backup, format check, read-back).
    use alt_hub::win::hidpp as h;
    let lighting = [h::COLOR_LED_EFFECTS, h::RGB_EFFECTS, h::PER_KEY_LIGHTING, h::BRIGHTNESS];
    let info = func == 0 && params.is_empty() && args.iter().any(|a| a == "--info");
    let read = info || h::READ_ONLY_CALLS.contains(&(feature, func));
    if !read && !lighting.contains(&feature) {
        bail!("ahub raw で変えられるのはライトだけです（本体プロファイルは ahub onboard を使ってください）");
    }
    if !read {
        cli_ghub_guard(args)?;
    }
    let o = dev::open(sel)?;
    o.authorize()?;
    let r = if info {
        o.ch.call_info(o.devidx, feature)
    } else if alt_hub::win::hidpp::READ_ONLY_CALLS.contains(&(feature, func)) {
        o.ch.call(o.devidx, feature, func, &params)
    } else {
        o.ch.write_call(o.devidx, feature, func, &params)
    };
    match r {
        Ok(r) => println!("{}", dev::to_hex(&r)),
        Err(e) => bail!("{:?}", e),
    }
    Ok(())
}
