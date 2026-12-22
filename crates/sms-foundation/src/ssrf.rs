use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use sms_contracts::{AppError, ErrorCode};
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectPolicy {
    Disabled,
    Limited { max_hops: u8 },
}

impl RedirectPolicy {
    pub fn max_hops(self) -> Result<u8, AppError> {
        match self {
            Self::Disabled => Ok(0),
            Self::Limited { max_hops } if max_hops <= 5 => Ok(max_hops),
            Self::Limited { .. } => Err(AppError::new(
                ErrorCode::InvalidArgument,
                "redirect limit must be between 0 and 5",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyPolicy {
    System,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsrfPolicy {
    Disabled,
    PublicOnly,
    PublicOrLoopback,
}

#[async_trait]
pub trait DnsResolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, AppError>;
}

#[derive(Debug, Default)]
pub struct SystemDnsResolver;

#[async_trait]
impl DnsResolver for SystemDnsResolver {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, AppError> {
        let lookup = tokio::net::lookup_host((host, port)).await.map_err(|_| {
            AppError::new(
                ErrorCode::NetworkError,
                "DNS resolution failed for destination host",
            )
        })?;
        let addresses: Vec<IpAddr> = lookup.map(|address| address.ip()).collect();
        if addresses.is_empty() {
            return Err(AppError::new(
                ErrorCode::NetworkError,
                "DNS resolution returned no addresses",
            ));
        }
        Ok(deduplicate(addresses))
    }
}

#[derive(Clone)]
pub enum DnsPolicy {
    System,
    Custom(Arc<dyn DnsResolver>),
    Pinned(Vec<IpAddr>),
}

impl DnsPolicy {
    pub fn custom<R>(resolver: R) -> Self
    where
        R: DnsResolver + 'static,
    {
        Self::Custom(Arc::new(resolver))
    }
}

pub fn validate_ip(ip: IpAddr, policy: SsrfPolicy) -> Result<(), AppError> {
    if policy == SsrfPolicy::Disabled {
        return Ok(());
    }
    match ip {
        IpAddr::V4(ipv4) => validate_ipv4(ipv4, policy),
        IpAddr::V6(ipv6) => validate_ipv6(ipv6, policy),
    }
}

fn validate_ipv4(ip: Ipv4Addr, policy: SsrfPolicy) -> Result<(), AppError> {
    if ip.is_loopback() {
        return if policy == SsrfPolicy::PublicOrLoopback {
            Ok(())
        } else {
            Err(blocked_address("loopback"))
        };
    }
    let value = u32::from(ip);
    let forbidden = [
        ("this network", 0x0000_0000, 8),
        ("private", 0x0a00_0000, 8),
        ("carrier-grade NAT", 0x6440_0000, 10),
        ("link-local", 0xa9fe_0000, 16),
        ("private", 0xac10_0000, 12),
        ("IETF protocol assignment", 0xc000_0000, 24),
        ("documentation", 0xc000_0200, 24),
        ("6to4 relay anycast", 0xc058_6300, 24),
        ("private", 0xc0a8_0000, 16),
        ("benchmarking", 0xc612_0000, 15),
        ("documentation", 0xc633_6400, 24),
        ("documentation", 0xcb00_7100, 24),
        ("multicast", 0xe000_0000, 4),
        ("reserved", 0xf000_0000, 4),
    ];
    for (category, network, prefix) in forbidden {
        let mask = if prefix == 0 {
            0
        } else {
            u32::MAX << (32 - prefix)
        };
        if value & mask == network {
            return Err(blocked_address(category));
        }
    }
    Ok(())
}

fn validate_ipv6(ip: Ipv6Addr, policy: SsrfPolicy) -> Result<(), AppError> {
    if ip.is_loopback() {
        return if policy == SsrfPolicy::PublicOrLoopback {
            Ok(())
        } else {
            Err(blocked_address("loopback"))
        };
    }
    if ip.is_unspecified() {
        return Err(blocked_address("unspecified"));
    }
    if ip.to_ipv4_mapped().is_some() || ip.to_ipv4().is_some() {
        return Err(blocked_address("IPv4-mapped or compatible IPv6"));
    }
    let segments = ip.segments();
    let first = segments[0];
    if first & 0xfe00 != 0xfc00 {
        // Continue with specific ranges below.
    } else {
        return Err(blocked_address("unique local"));
    }
    if first & 0xffc0 == 0xfe80 {
        return Err(blocked_address("link-local"));
    }
    if first & 0xff00 == 0xff00 {
        return Err(blocked_address("multicast"));
    }
    if first == 0x2001 && segments[1] == 0x0db8 {
        return Err(blocked_address("documentation"));
    }
    if first == 0x2001 && segments[1] == 0x0000 {
        return Err(blocked_address("Teredo"));
    }
    if first == 0x2002 {
        return Err(blocked_address("6to4"));
    }
    if first == 0x0100 && segments[1] == 0 && segments[2] == 0 && segments[3] == 0 {
        return Err(blocked_address("discard-only"));
    }
    if first & 0xe000 != 0x2000 {
        return Err(blocked_address("non-global unicast"));
    }
    if first == 0x3fff && segments[1] & 0xf000 == 0 {
        return Err(blocked_address("documentation"));
    }
    let _ = policy;
    Ok(())
}

fn blocked_address(category: &str) -> AppError {
    AppError::new(
        ErrorCode::BlockedPolicy,
        format!("blocked destination address category: {category}"),
    )
}

pub async fn resolve_ips(
    host: &str,
    port: u16,
    policy: &DnsPolicy,
) -> Result<Vec<IpAddr>, AppError> {
    let trimmed = host.trim_matches(['[', ']']);
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let addresses = match policy {
        DnsPolicy::System => SystemDnsResolver.resolve(trimmed, port).await?,
        DnsPolicy::Custom(resolver) => resolver.resolve(trimmed, port).await?,
        DnsPolicy::Pinned(addresses) => addresses.clone(),
    };
    if addresses.is_empty() {
        return Err(AppError::new(
            ErrorCode::NetworkError,
            "DNS resolution returned no addresses",
        ));
    }
    Ok(deduplicate(addresses))
}

/// Resolve addresses and validate every returned address.
///
/// For `SsrfPolicy::Disabled` with system DNS, `None` means the HTTP client may
/// use its native resolver directly. All other combinations return pinned,
/// validated addresses.
pub async fn resolve_host_for_policy(
    host: &str,
    port: u16,
    dns: &DnsPolicy,
    ssrf: SsrfPolicy,
) -> Result<Option<Vec<IpAddr>>, AppError> {
    if ssrf == SsrfPolicy::Disabled && matches!(dns, DnsPolicy::System) {
        if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
            return Ok(None);
        }
        return Ok(None);
    }
    let addresses = resolve_ips(host, port, dns).await?;
    if ssrf != SsrfPolicy::Disabled {
        for address in &addresses {
            validate_ip(*address, ssrf)?;
        }
    }
    Ok(Some(addresses))
}

pub fn validate_http_url(url: &Url, ssrf: SsrfPolicy) -> Result<(), AppError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "only http and https URLs are allowed",
        ));
    }
    if url.host().is_none() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "URL must contain a destination host",
        ));
    }
    if ssrf != SsrfPolicy::Disabled {
        let has_userinfo = !url.username().is_empty()
            || url
                .as_str()
                .split_once("://")
                .and_then(|(_, rest)| rest.split('/').next())
                .is_some_and(|authority| authority.contains('@'));
        if has_userinfo {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "URL userinfo is not allowed for restricted requests",
            ));
        }
    }
    Ok(())
}

pub fn sanitize_url_for_error(url: &Url) -> String {
    let host = match url.host() {
        Some(Host::Ipv6(ip)) => format!("[{ip}]"),
        Some(host) => host.to_string(),
        None => "invalid-host".to_string(),
    };
    match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

pub async fn resolve_redirect_target(
    current: &Url,
    location: &str,
    dns: &DnsPolicy,
    ssrf: SsrfPolicy,
) -> Result<(Url, Option<Vec<IpAddr>>), AppError> {
    let next = redirect_url(current, location, ssrf)?;
    let (host, port) = host_and_port(&next)?;
    let pinned = resolve_host_for_policy(&host, port, dns, ssrf).await?;
    Ok((next, pinned))
}

pub fn redirect_url(current: &Url, location: &str, ssrf: SsrfPolicy) -> Result<Url, AppError> {
    if location.contains('\0') || location.contains('\r') || location.contains('\n') {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "redirect location contains control characters",
        ));
    }
    let next = current
        .join(location.trim())
        .map_err(|_| AppError::new(ErrorCode::BlockedPolicy, "redirect location is invalid"))?;
    validate_http_url(&next, ssrf)?;
    Ok(next)
}

pub fn host_and_port(url: &Url) -> Result<(String, u16), AppError> {
    let port = url.port_or_known_default().ok_or_else(|| {
        AppError::new(
            ErrorCode::BlockedPolicy,
            "URL has no supported destination port",
        )
    })?;
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_string(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "URL must contain a destination host",
            ));
        }
    };
    Ok((host, port))
}

pub fn pinned_socket_addresses(addresses: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    addresses
        .iter()
        .map(|address| SocketAddr::new(*address, port))
        .collect()
}

fn deduplicate(addresses: Vec<IpAddr>) -> Vec<IpAddr> {
    let mut unique = Vec::new();
    for address in addresses {
        if !unique.contains(&address) {
            unique.push(address);
        }
    }
    unique
}
