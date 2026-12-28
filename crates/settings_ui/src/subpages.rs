use super::{
    PROJECT, SettingsPage, SettingsPageItem, SettingsWindow, SubPage, SubPageLink, SubPageType,
    USER, pages,
};
use gpui::{Entity, Focusable, ScrollHandle, Window};
use project::DisableAiSettings;
use settings::Settings;
use ui::prelude::*;
use zed_actions::AGENT_SKILLS_SETTINGS_PATH;

impl SettingsWindow {
    pub(super) fn current_page_index(&self) -> usize {
        if self.navbar_entries.is_empty() {
            return 0;
        }

        self.navbar_entries[self.navbar_entry].page_index
    }

    pub(super) fn current_page(&self) -> &SettingsPage {
        &self.pages[self.current_page_index()]
    }

    pub(super) fn is_navbar_entry_selected(&self, ix: usize) -> bool {
        ix == self.navbar_entry
    }

    pub(super) fn update_navbar_entry_from_scroll_position(&mut self, window: &Window) {
        if self.navbar_entries.get(self.navbar_entry).is_none() || !self.sub_page_stack.is_empty() {
            return;
        }

        let root_index = self.root_entry_containing(self.navbar_entry);
        if !self.navbar_entries[root_index].expanded && !self.has_query {
            self.navbar_entry = root_index;
            return;
        }

        // The list's first row is the page title, not a settings item.
        let top_index = self
            .list_state
            .logical_scroll_top()
            .item_ix
            .saturating_sub(1);
        let viewport = self.list_state.viewport_bounds();
        let section_index = self
            .visible_page_items()
            .enumerate()
            .filter_map(|(position, (index, item))| {
                if !matches!(item, SettingsPageItem::SectionHeader(_)) {
                    return None;
                }
                let near_top = position <= top_index
                    || self
                        .list_state
                        .bounds_for_item(position + 1)
                        .is_some_and(|bounds| {
                            bounds.intersects(&viewport)
                                && bounds.top() <= viewport.top() + window.rem_size() * 1.5
                        });
                near_top.then_some(index)
            })
            .last();

        self.navbar_entry = section_index
            .and_then(|section_index| {
                self.navbar_entries.iter().position(|entry| {
                    entry.page_index == self.current_page_index()
                        && entry.item_index == Some(section_index)
                })
            })
            .unwrap_or(root_index);
    }

    pub(super) fn push_sub_page(
        &mut self,
        sub_page_link: SubPageLink,
        section_header: SharedString,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        self.sandbox_host_validation_error = None;
        self.sub_page_stack
            .push(SubPage::new(sub_page_link, section_header));
        self.retry_llm_provider_authentication(cx);
        self.content_focus_handle.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Push a dynamically-created sub-page with a custom render function.
    /// This is useful for nested sub-pages that aren't defined in the main pages list.
    pub fn push_dynamic_sub_page(
        &mut self,
        title: impl Into<SharedString>,
        section_header: impl Into<SharedString>,
        json_path: Option<&'static str>,
        in_json: bool,
        render: fn(
            &SettingsWindow,
            &ScrollHandle,
            &mut Window,
            &mut Context<SettingsWindow>,
        ) -> AnyElement,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        self.regex_validation_error = None;
        let sub_page_link = SubPageLink {
            title: title.into(),
            r#type: SubPageType::default(),
            description: None,
            search_aliases: &[],
            json_path,
            in_json,
            files: USER,
            render,
        };
        self.push_sub_page(sub_page_link, section_header.into(), window, cx);
    }

    pub(crate) fn skill_creator_page(&self) -> Option<Entity<pages::SkillCreatorPage>> {
        self.skill_creator_page
            .as_ref()
            .map(|(page, _)| page.clone())
    }

    /// If the creator is already the active sub-page, the open mode is applied
    /// to the existing form instead
    pub fn open_skill_creator_sub_page(
        &mut self,
        open_mode: pages::SkillCreatorOpenMode,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        let creator_is_active_sub_page = self
            .sub_page_stack
            .last()
            .is_some_and(|sub_page| sub_page.link.r#type == SubPageType::SkillCreator);

        if creator_is_active_sub_page && let Some((page, _)) = &self.skill_creator_page {
            let page = page.clone();
            page.update(cx, |page, cx| page.apply_open_mode(open_mode, window, cx));
            return;
        }

        let settings_window = cx.weak_entity();
        let page = cx.new(|cx| pages::SkillCreatorPage::new(settings_window, window, cx));

        let subscription =
            cx.subscribe_in(
                &page,
                window,
                |this, _page, event: &pages::SkillCreatorEvent, window, cx| match event {
                    pages::SkillCreatorEvent::Dismissed | pages::SkillCreatorEvent::Saved => {
                        if this.sub_page_stack.last().is_some_and(|sub_page| {
                            sub_page.link.r#type == SubPageType::SkillCreator
                        }) {
                            this.pop_sub_page(window, cx);
                        }
                    }
                },
            );

        self.skill_creator_page = Some((page.clone(), subscription));

        let sub_page_link = SubPageLink {
            title: "Create Skill".into(),
            r#type: SubPageType::SkillCreator,
            description: None,
            search_aliases: &[],
            json_path: None,
            in_json: false,
            files: USER | PROJECT,
            render: pages::render_skill_creator_page,
        };

        self.push_sub_page(sub_page_link, "Agent".into(), window, cx);

        let creating_from_url = !matches!(open_mode, pages::SkillCreatorOpenMode::Url { .. });
        page.update(cx, |page, cx| {
            page.apply_open_mode(open_mode, window, cx);
        });
        if creating_from_url {
            let name_editor_focus_handle = page.read(cx).name_editor_focus_handle(cx);
            window.focus(&name_editor_focus_handle, cx);
        }
    }

    pub fn navigate_to_skill_creator(
        &mut self,
        open_mode: pages::SkillCreatorOpenMode,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        self.sub_page_stack.clear();
        let skills_page_index = self.pages.iter().position(|page| {
            page.items.iter().any(|item| {
                matches!(
                    item,
                    SettingsPageItem::SubPageLink(link)
                        if link.json_path == Some(AGENT_SKILLS_SETTINGS_PATH)
                )
            })
        });
        if let Some(page_index) = skills_page_index
            && let Some(navbar_entry_index) = self
                .navbar_entries
                .iter()
                .position(|entry| entry.page_index == page_index && entry.is_root)
        {
            self.open_navbar_entry_page(navbar_entry_index);
        }
        self.navigate_to_sub_page(AGENT_SKILLS_SETTINGS_PATH, window, cx);
        self.open_skill_creator_sub_page(open_mode, window, cx);
    }

    /// Navigate to a sub-page by its json_path.
    /// Returns true if the sub-page was found and pushed, false otherwise.
    pub fn navigate_to_sub_page(
        &mut self,
        json_path: &str,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) -> bool {
        for page in &self.pages {
            for (item_index, item) in page.items.iter().enumerate() {
                if let SettingsPageItem::SubPageLink(sub_page_link) = item {
                    if sub_page_link.json_path == Some(json_path) {
                        let section_header = page
                            .items
                            .iter()
                            .take(item_index)
                            .rev()
                            .find_map(|item| item.header_text().map(SharedString::new_static))
                            .unwrap_or_else(|| "Settings".into());

                        self.push_sub_page(sub_page_link.clone(), section_header, window, cx);
                        return true;
                    }
                }
            }
        }
        false
    }

    pub(crate) fn pop_sub_page(&mut self, window: &mut Window, cx: &mut Context<SettingsWindow>) {
        self.regex_validation_error = None;
        self.sandbox_host_validation_error = None;
        if let Some(popped) = self.sub_page_stack.pop()
            && popped.link.r#type == SubPageType::SkillCreator
        {
            self.skill_creator_page = None;
        }
        self.retry_llm_provider_authentication(cx);
        self.content_focus_handle.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn retry_llm_provider_authentication(&self, cx: &mut Context<Self>) {
        if self.sub_page_stack.last().is_some_and(|sub_page| {
            sub_page.link.json_path == Some("llm_providers")
                && sub_page.link.title.as_ref() == "LLM Providers"
        }) && !DisableAiSettings::get_global(cx).disable_ai
        {
            language_model::LanguageModelRegistry::global(cx)
                .update(cx, |registry, cx| registry.retry_authentication(cx));
        }
    }
}
