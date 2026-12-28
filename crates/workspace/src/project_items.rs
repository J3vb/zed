use super::{
    ItemHandle, Pane, ProjectItem, ProjectItemRegistry, Workspace, WorkspaceItemBuilder,
    WorkspaceSettings, ui,
};
use crate::item::ItemBufferKind;
use anyhow::Result;
use gpui::{App, AppContext, Context, Entity, Task, WeakEntity};
use project::{ProjectEntryId, ProjectPath};
use settings::Settings;
use ui::Window;

impl Workspace {
    pub(super) fn pane_containing_project_item(
        &self,
        requested_pane: &WeakEntity<Pane>,
        project_entry_id: Option<ProjectEntryId>,
        project_path: &ProjectPath,
        cx: &App,
    ) -> Option<Entity<Pane>> {
        let pane_contains_project_item = |pane: &Entity<Pane>| {
            pane.read(cx).items().any(|item| {
                if item.buffer_kind(cx) != ItemBufferKind::Singleton {
                    return false;
                }

                if let Some(project_entry_id) = project_entry_id {
                    item.project_entry_ids(cx).as_slice() == [project_entry_id]
                } else {
                    item.project_path(cx).as_ref() == Some(project_path)
                }
            })
        };

        let requested_pane = requested_pane.upgrade();
        if let Some(requested_pane) = requested_pane.as_ref()
            && pane_contains_project_item(requested_pane)
        {
            return Some(requested_pane.clone());
        }

        self.panes.iter().find_map(|pane| {
            if requested_pane.as_ref() == Some(pane) || !pane_contains_project_item(pane) {
                None
            } else {
                Some(pane.clone())
            }
        })
    }

    pub(super) fn load_path(
        &mut self,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<(Option<ProjectEntryId>, WorkspaceItemBuilder)>> {
        let registry = cx.default_global::<ProjectItemRegistry>().clone();
        registry.open_path(self.project(), &path, window, cx)
    }

    pub fn find_project_item<T>(
        &self,
        pane: &Entity<Pane>,
        project_item: &Entity<T::Item>,
        cx: &App,
    ) -> Option<Entity<T>>
    where
        T: ProjectItem,
    {
        use project::ProjectItem as _;
        let project_item = project_item.read(cx);
        let entry_id = project_item.entry_id(cx);
        let project_path = project_item.project_path(cx);

        let mut item = None;
        if let Some(entry_id) = entry_id {
            item = pane.read(cx).item_for_entry(entry_id, cx);
        }
        if item.is_none()
            && let Some(project_path) = project_path
        {
            item = pane.read(cx).item_for_path(project_path, cx);
        }

        item.and_then(|item| item.downcast::<T>())
    }

    /// Passing `None` for `pane` uses the active pane as the default destination
    /// and honors `reveal_if_open`. Passing a pane explicitly limits reuse and
    /// opening to that pane.
    pub fn open_project_item<T>(
        &mut self,
        pane: Option<Entity<Pane>>,
        project_item: Entity<T::Item>,
        activate_pane: bool,
        focus_item: bool,
        keep_old_preview: bool,
        allow_new_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<T>
    where
        T: ProjectItem,
    {
        let reveal_if_open = pane.is_none() && WorkspaceSettings::get_global(cx).reveal_if_open;
        let requested_pane = pane.unwrap_or_else(|| self.active_pane.clone());
        let existing_item = self
            .find_project_item(&requested_pane, &project_item, cx)
            .map(|item| (requested_pane.clone(), item))
            .or_else(|| {
                if reveal_if_open {
                    self.panes.iter().find_map(|pane| {
                        if pane == &requested_pane {
                            None
                        } else {
                            self.find_project_item(pane, &project_item, cx)
                                .map(|item| (pane.clone(), item))
                        }
                    })
                } else {
                    None
                }
            });
        let pane = existing_item
            .as_ref()
            .map(|(pane, _)| pane.clone())
            .unwrap_or(requested_pane);
        let old_item_id = pane.read(cx).active_item().map(|item| item.item_id());

        if let Some((_, item)) = existing_item {
            if !keep_old_preview
                && let Some(old_id) = old_item_id
                && old_id != item.item_id()
            {
                // switching to a different item, so unpreview old active item
                pane.update(cx, |pane, _| {
                    pane.unpreview_item_if_preview(old_id);
                });
            }

            self.activate_item(&item, activate_pane, focus_item, window, cx);
            if !allow_new_preview {
                pane.update(cx, |pane, _| {
                    pane.unpreview_item_if_preview(item.item_id());
                });
            }
            return item;
        }

        let item = pane.update(cx, |pane, cx| {
            cx.new(|cx| {
                T::for_project_item(self.project().clone(), Some(pane), project_item, window, cx)
            })
        });
        let mut destination_index = None;
        pane.update(cx, |pane, cx| {
            if !keep_old_preview && let Some(old_id) = old_item_id {
                pane.unpreview_item_if_preview(old_id);
            }
            if allow_new_preview {
                destination_index = pane.replace_preview_item_id(item.item_id(), window, cx);
            }
        });

        self.add_item(
            pane,
            Box::new(item.clone()),
            destination_index,
            activate_pane,
            focus_item,
            window,
            cx,
        );
        item
    }
}
