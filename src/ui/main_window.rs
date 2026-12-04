//! 主窗口组件
//!
//! 主窗口持有当前页面和所有页面的实体。

use crate::app::AppState;
use crate::ui::layout::AppLayout;
use crate::ui::pages::{
    CapturePage, ChannelPage, HomePage, RecordingPage, SettingsPage, TasksPage, ToolsPage,
};
use gpui::*;
use gpui_kit::component::ActiveTheme;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Home,
    Recording,
    Capture,
    Channel,
    Tasks,
    Tools,
    Settings,
}

impl Page {
    fn select(&mut self, destination: Self, origin: Option<Self>) -> bool {
        if *self == destination || origin.is_some_and(|origin| origin != *self) {
            return false;
        }
        *self = destination;
        true
    }
}

/// 主窗口组件
pub struct MainWindow {
    page: Page,
    /// 缓存的首页 Entity
    home_page: Entity<HomePage>,
    /// 缓存的任务页 Entity
    tasks_page: Entity<TasksPage>,
    /// 缓存的工具页 Entity
    tools_page: Entity<ToolsPage>,
    /// 缓存的设置页 Entity
    settings_page: Entity<SettingsPage>,
    /// 缓存的频道页 Entity
    channel_page: Entity<ChannelPage>,
    /// 缓存的录制页 Entity
    recording_page: Entity<RecordingPage>,
    /// 缓存的嗅探页 Entity
    capture_page: Entity<CapturePage>,
}

impl MainWindow {
    /// 创建新的主窗口
    pub fn new(app_state: Arc<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 预先创建并缓存所有页面 Entity
        let home_page = cx.new(|cx| HomePage::new(app_state.clone(), window, cx));
        let tasks_page = cx.new(|cx| TasksPage::new(app_state.clone(), window, cx));
        let tools_page = cx.new(|cx| ToolsPage::new(app_state.clone(), window, cx));
        let settings_page = cx.new(|cx| SettingsPage::new(app_state.clone(), window, cx));
        let channel_page = cx.new(|cx| ChannelPage::new(app_state.clone(), window, cx));
        let recording_page = cx.new(|cx| RecordingPage::new(app_state.clone(), window, cx));
        let capture_page = cx.new(|cx| CapturePage::new(app_state.clone(), window, cx));

        // 异步入队结束时，只有来源页面仍然可见才切换页面。
        cx.subscribe(&home_page, |this, _, destination: &Page, cx| {
            this.select_page(*destination, Some(Page::Home), cx);
        })
        .detach();
        cx.subscribe(&channel_page, |this, _, destination: &Page, cx| {
            this.select_page(*destination, Some(Page::Channel), cx);
        })
        .detach();
        cx.subscribe(&tasks_page, |this, _, destination: &Page, cx| {
            this.select_page(*destination, Some(Page::Tasks), cx);
        })
        .detach();

        // 语言切换使所有缓存页面失效，但不重建页面、输入或任务。
        cx.observe_global::<crate::i18n::LocaleChanged>(|this, cx| {
            this.home_page.update(cx, |_, cx| cx.notify());
            this.tasks_page.update(cx, |_, cx| cx.notify());
            this.tools_page.update(cx, |_, cx| cx.notify());
            this.settings_page.update(cx, |_, cx| cx.notify());
            this.channel_page.update(cx, |_, cx| cx.notify());
            this.recording_page.update(cx, |_, cx| cx.notify());
            this.capture_page.update(cx, |_, cx| cx.notify());
            cx.notify();
        })
        .detach();

        Self {
            page: Page::default(),
            home_page,
            tasks_page,
            tools_page,
            settings_page,
            channel_page,
            recording_page,
            capture_page,
        }
    }

    fn select_page(&mut self, destination: Page, origin: Option<Page>, cx: &mut Context<Self>) {
        if self.page.select(destination, origin) {
            cx.notify();
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyView = match self.page {
            Page::Home => self.home_page.clone().into(),
            Page::Recording => self.recording_page.clone().into(),
            Page::Capture => self.capture_page.clone().into(),
            Page::Channel => self.channel_page.clone().into(),
            Page::Tasks => self.tasks_page.clone().into(),
            Page::Tools => self.tools_page.clone().into(),
            Page::Settings => self.settings_page.clone().into(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .child(AppLayout::new(
                self.page,
                content,
                cx.listener(|this, page: &Page, _, cx| this.select_page(*page, None, cx)),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::Page;

    #[test]
    fn download_completion_follows_only_the_visible_source_page() {
        for origin in [Page::Home, Page::Channel] {
            let mut page = origin;
            assert!(page.select(Page::Recording, None));
            assert!(!page.select(Page::Tasks, Some(origin)));
            assert_eq!(page, Page::Recording);

            assert!(page.select(origin, None));
            assert!(page.select(Page::Tasks, Some(origin)));
            assert_eq!(page, Page::Tasks);
            assert!(page.select(Page::Home, Some(Page::Tasks)));
            assert_eq!(page, Page::Home);
        }
    }
}
