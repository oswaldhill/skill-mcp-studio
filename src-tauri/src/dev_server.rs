//! 开发态静态服务（`SMS_GUI_DEV=1` 专用）。
//!
//! ## 为什么需要它
//!
//! P2-12 最初的做法是把主窗口导航到 `file://.../gui/dashboard.html`，好处是零成本、
//! 改完刷新即可。但 `file://` 页面的 `Origin` 是 `null`，Tauri 2 的 IPC 校验要求
//! Origin 是合法 URL，于是**所有 `invoke` 命令被拒**，界面弹出：
//!
//! > 命令执行失败：Origin header is not a valid URL
//!
//! 也就是说开发态能看见页面、却看不见任何数据（issue #26）。生产态不受影响，
//! 因为生产用 `tauri://localhost` 加载嵌入资源，Origin 合法。
//!
//! ## 做法
//!
//! 改为在 `127.0.0.1` 的随机端口起一个**只读**静态服务，把窗口导航到
//! `http://127.0.0.1:<port>/dashboard.html`。`127.0.0.1` 的 Origin 合法，
//! IPC 恢复正常，同时仍满足「改完刷新即可」的开发体验。
//!
//! ## 安全边界
//!
//! 仅在设置了 `SMS_GUI_DEV` 时才启动；只服务 `gui/` 目录下的文件；
//! 绑定回环地址、随机端口；拒绝 `..` 路径穿越；只响应 GET/HEAD。
//! 进程退出即随线程结束（服务线程设置为 daemon 语义，不阻塞退出）。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

/// 已启动服务的根目录与端口。
pub struct DevServer {
    pub port: u16,
    pub root: PathBuf,
}

impl DevServer {
    /// 窗口应导航到的地址。
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/dashboard.html", self.port)
    }
}

/// 启动只读静态服务，返回服务信息。
///
/// `root` 是 `gui/` 目录（源树里的那份，不是构建产物）。
pub fn start(root: PathBuf) -> std::io::Result<DevServer> {
    // 端口交给系统分配，避免与用户其它服务冲突。
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let root_for_thread = root.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    // 单个连接处理失败不能拖垮整个服务，忽略错误继续 accept。
                    let _ = handle(s, &root_for_thread);
                }
                Err(_) => break,
            }
        }
    });

    Ok(DevServer { port, root })
}

fn handle(mut stream: TcpStream, root: &Path) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;

    // 读完请求头（本服务不依赖任何头部，读掉即可，避免连接半关闭）。
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");

    // 逐请求打日志：开发态排查「页面空白 / 资源 404」时，这条比任何推测都直接。
    eprintln!("[SMS_GUI_DEV] {method} {raw_path}");

    if method != "GET" && method != "HEAD" {
        return respond(
            &mut stream,
            405,
            "text/plain; charset=utf-8",
            b"method not allowed",
        );
    }

    let Some(path) = resolve(root, raw_path) else {
        return respond(&mut stream, 403, "text/plain; charset=utf-8", b"forbidden");
    };

    let body = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            return respond(&mut stream, 404, "text/plain; charset=utf-8", b"not found");
        }
    };

    let mime = mime_for(&path);
    if method == "HEAD" {
        return respond(&mut stream, 200, mime, b"");
    }
    respond(&mut stream, 200, mime, &body)
}

/// 把请求路径映射到 `root` 下的真实文件，拒绝越界。
fn resolve(root: &Path, raw_path: &str) -> Option<PathBuf> {
    // 去掉查询串与片段，只保留路径部分。
    let path_only = raw_path.split(['?', '#']).next().unwrap_or("/");
    let rel = path_only.trim_start_matches('/');
    let rel = if rel.is_empty() {
        "dashboard.html"
    } else {
        rel
    };

    // 拒绝任何形式的路径穿越（含已编码形式由浏览器/客户端事先解码后的结果）。
    if rel.split('/').any(|seg| seg == "..") {
        return None;
    }
    if rel.contains('\\') {
        return None;
    }

    let candidate = root.join(rel);
    // 双保险：规范化后必须仍在 root 之下。
    let canon_root = root.canonicalize().ok()?;
    let canon = candidate.canonicalize().ok()?;
    if !canon.starts_with(&canon_root) {
        return None;
    }
    Some(canon)
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        len = body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_parent_traversal() {
        let tmp = std::env::temp_dir();
        assert!(resolve(&tmp, "/../etc/passwd").is_none());
        assert!(resolve(&tmp, "/a/../../b").is_none());
    }

    #[test]
    fn resolve_rejects_backslash() {
        let tmp = std::env::temp_dir();
        assert!(resolve(&tmp, "/a\\b").is_none());
    }

    #[test]
    fn mime_maps_common_extensions() {
        assert_eq!(mime_for(Path::new("x.html")), "text/html; charset=utf-8");
        assert_eq!(
            mime_for(Path::new("x.js")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(mime_for(Path::new("x.svg")), "image/svg+xml");
        assert_eq!(
            mime_for(Path::new("x.unknownext")),
            "application/octet-stream"
        );
    }
}
