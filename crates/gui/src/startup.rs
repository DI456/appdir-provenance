//! 开机自启: 优先用计划任务 AppDirCore (schtasks, /rl highest), 失败则回退到
//! HKCU Run 注册表项。开关状态 is_installed() 每次真实查询系统。

use std::process::Command;

const TASK_NAME: &str = "AppDirCore";
const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "AppDirCore";

fn core_exe() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let core = exe.parent()?.join("appdir-core.exe");
    if core.is_file() {
        Some(core.display().to_string())
    } else {
        None
    }
}

fn command_output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.output()
}

/// 当前是否已存在任一自启方案。
pub fn is_installed() -> bool {
    task_exists().unwrap_or(false) || reg_value_exists().unwrap_or(false)
}

fn task_exists() -> std::io::Result<bool> {
    let out = command_output(
        Command::new("schtasks").args(["/query", "/tn", TASK_NAME]),
    )?;
    Ok(out.status.success())
}

fn reg_value_exists() -> std::io::Result<bool> {
    let out = command_output(
        Command::new("reg").args(["query", RUN_KEY, "/v", RUN_VALUE]),
    )?;
    Ok(out.status.success())
}

/// 开/关自启。返回给 UI 的提示文本。
pub fn set_enabled(enable: bool) -> Result<String, String> {
    if enable {
        let Some(target) = core_exe() else {
            return Err("未找到同目录的 appdir-core.exe, 无法设置自启".into());
        };
        // 方案 A: 计划任务 (最高权限, ETW 需要)。非管理员会失败 -> 回退注册表。
        let out = command_output(Command::new("schtasks").args([
            "/create", "/tn", TASK_NAME, "/sc", "onlogon", "/rl", "highest", "/f",
            "/tr", &format!("\\\"{target}\\\""),
        ]))
        .map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok("已创建计划任务 AppDirCore (开机自启, 最高权限)".into());
        }
        let out = command_output(Command::new("reg").args([
            "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &target, "/f",
        ]))
        .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok("已写入 HKCU Run 注册表项 (注意: 此方式启动可能无管理员权限, ETW 不可用)".into())
        } else {
            Err(format!(
                "schtasks 与 reg add 均失败; schtasks: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    } else {
        let mut msgs: Vec<String> = Vec::new();
        if let Ok(out) = command_output(
            Command::new("schtasks").args(["/delete", "/tn", TASK_NAME, "/f"]),
        ) {
            if out.status.success() {
                msgs.push("已删除计划任务 AppDirCore".into());
            }
        }
        if let Ok(out) = command_output(
            Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]),
        ) {
            if out.status.success() {
                msgs.push("已删除 HKCU Run 注册表项".into());
            }
        }
        if msgs.is_empty() {
            Ok("未发现已安装的自启项".into())
        } else {
            Ok(msgs.join(", "))
        }
    }
}
