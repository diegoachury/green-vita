//! The `X-MS-Device-Info` header. Standard library only: `rustc --test` runs it.

const FULL: &str = r#"{"appInfo":{"env":{"clientAppId":"www.xbox.com","clientAppType":"browser","clientAppVersion":"26.1.97","clientSdkVersion":"10.3.7","httpEnvironment":"prod","sdkInstallId":""}},"dev":{"hw":{"make":"Microsoft","model":"unknown","sdktype":"web"},"os":{"name":"android","ver":"22631.2715","platform":"desktop"},"displayInfo":{"dimensions":{"widthInPixels":1280,"heightInPixels":720},"pixelDensity":{"dpiX":1,"dpiY":1}},"browser":{"browserName":"chrome","browserVersion":"140.0.3485.54"}}}"#;
/// The same with the Vita's screen at 16:9, for the Lab trial `540p51`.
const PANEL: &str = r#"{"appInfo":{"env":{"clientAppId":"www.xbox.com","clientAppType":"browser","clientAppVersion":"26.1.97","clientSdkVersion":"10.3.7","httpEnvironment":"prod","sdkInstallId":""}},"dev":{"hw":{"make":"Microsoft","model":"unknown","sdktype":"web"},"os":{"name":"android","ver":"22631.2715","platform":"desktop"},"displayInfo":{"dimensions":{"widthInPixels":960,"heightInPixels":540},"pixelDensity":{"dpiX":1,"dpiY":1}},"browser":{"browserName":"chrome","browserVersion":"140.0.3485.54"}}}"#;

pub(crate) fn json(panel: bool) -> &'static str {
    if panel { PANEL } else { FULL }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_declared_screen_changes() {
        let size = |w, h| format!(r#""dimensions":{{"widthInPixels":{w},"heightInPixels":{h}}}"#);
        assert_eq!(json(false).matches(&size(1280, 720)).count(), 1);
        assert_eq!(json(true), json(false).replace(&size(1280, 720), &size(960, 540)));
        assert_ne!(json(true), json(false));
    }
}
