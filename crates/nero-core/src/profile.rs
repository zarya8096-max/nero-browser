use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f32,
    pub is_mobile: bool,
    pub has_touch: bool,
    #[serde(default)]
    pub prefers_dark: bool,
    #[serde(default)]
    pub print_media: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            device_scale_factor: 1.0,
            is_mobile: false,
            has_touch: false,
            prefers_dark: false,
            print_media: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DevicePreset {
    ChromeDesktopLinux,
    ChromeDesktopMac,
    ChromeDesktopWindows,
    ChromeMobileAndroid,
}

/// Chromium-compatible browser identity, client hints, and navigator metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserProfile {
    pub user_agent: String,
    pub sec_ch_ua: String,
    pub sec_ch_ua_mobile: String,
    pub sec_ch_ua_platform: String,
    pub accept_language: String,
    pub platform: String,
    pub vendor: String,
    pub locale: String,
    pub timezone: String,
    pub hardware_concurrency: u32,
    pub device_memory: u32,
    pub viewport: Viewport,
    pub chrome_version: String,
}

impl Default for BrowserProfile {
    fn default() -> Self {
        Self::from_preset(DevicePreset::ChromeDesktopLinux)
    }
}

impl BrowserProfile {
    pub fn from_preset(preset: DevicePreset) -> Self {
        match preset {
            DevicePreset::ChromeDesktopLinux => Self {
                user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36".into(),
                sec_ch_ua: "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"".into(),
                sec_ch_ua_mobile: "?0".into(),
                sec_ch_ua_platform: "\"Linux\"".into(),
                accept_language: "en-US,en;q=0.9".into(),
                platform: "Linux x86_64".into(),
                vendor: "Google Inc.".into(),
                locale: "en-US".into(),
                timezone: "UTC".into(),
                hardware_concurrency: 8,
                device_memory: 8,
                viewport: Viewport::default(),
                chrome_version: "134.0.6998.88".into(),
            },
            DevicePreset::ChromeDesktopMac => Self {
                user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36".into(),
                sec_ch_ua: "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"".into(),
                sec_ch_ua_mobile: "?0".into(),
                sec_ch_ua_platform: "\"macOS\"".into(),
                accept_language: "en-US,en;q=0.9".into(),
                platform: "MacIntel".into(),
                vendor: "Google Inc.".into(),
                locale: "en-US".into(),
                timezone: "America/Los_Angeles".into(),
                hardware_concurrency: 10,
                device_memory: 8,
                viewport: Viewport {
                    width: 1440,
                    height: 900,
                    device_scale_factor: 2.0,
                    is_mobile: false,
                    has_touch: false,
                    prefers_dark: false,
                    print_media: false,
                },
                chrome_version: "134.0.6998.88".into(),
            },
            DevicePreset::ChromeDesktopWindows => Self {
                user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36".into(),
                sec_ch_ua: "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"".into(),
                sec_ch_ua_mobile: "?0".into(),
                sec_ch_ua_platform: "\"Windows\"".into(),
                accept_language: "en-US,en;q=0.9".into(),
                platform: "Win32".into(),
                vendor: "Google Inc.".into(),
                locale: "en-US".into(),
                timezone: "America/New_York".into(),
                hardware_concurrency: 8,
                device_memory: 8,
                viewport: Viewport {
                    width: 1920,
                    height: 1080,
                    device_scale_factor: 1.0,
                    is_mobile: false,
                    has_touch: false,
                    prefers_dark: false,
                    print_media: false,
                },
                chrome_version: "134.0.6998.88".into(),
            },
            DevicePreset::ChromeMobileAndroid => Self {
                user_agent: "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.6998.88 Mobile Safari/537.36".into(),
                sec_ch_ua: "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"".into(),
                sec_ch_ua_mobile: "?1".into(),
                sec_ch_ua_platform: "\"Android\"".into(),
                accept_language: "en-US,en;q=0.9".into(),
                platform: "Linux armv8l".into(),
                vendor: "Google Inc.".into(),
                locale: "en-US".into(),
                timezone: "UTC".into(),
                hardware_concurrency: 8,
                device_memory: 8,
                viewport: Viewport {
                    width: 412,
                    height: 915,
                    device_scale_factor: 2.625,
                    is_mobile: true,
                    has_touch: true,
                    prefers_dark: false,
                    print_media: false,
                },
                chrome_version: "134.0.6998.88".into(),
            },
        }
    }

    pub fn cdp_product_string(&self) -> String {
        format!("Chrome/{}", self.chrome_version)
    }
}
