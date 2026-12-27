use gpui::{
    Action, AnyElement, App, Context, FocusHandle, Focusable, Menu, MenuItem, Render, WeakEntity,
    Window, prelude::*,
};
use ui::{KeyBinding, prelude::*};
use util::ResultExt as _;
use workspace::Workspace;

use crate::page::{heading, page, section_label};

const PAGE_WIDTH: Rems = rems(72.);
const COLUMN_WIDTH: Rems = rems(20.);

/// All commands of the application menu, laid out in columns.
pub struct MorePage {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
}

impl MorePage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_some() {
            return;
        }
        let weak_workspace = cx.weak_entity();
        let more_page = cx.new(|cx| Self {
            workspace: weak_workspace,
            focus_handle: cx.focus_handle(),
        });
        workspace.show_page(more_page, window, cx);
    }

    /// Leaves the page first, so the action reaches the editor or the chat.
    fn run(&self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.close_page(window, cx);
                if !workspace.chat_fills_area(cx)
                    && let Some(item) = workspace.active_item(cx)
                {
                    item.item_focus_handle(cx).focus(window, cx);
                }
            })
            .log_err();
        window.dispatch_action(action.boxed_clone(), cx);
    }

    fn command_focus_handle(&self, window: &Window, cx: &App) -> FocusHandle {
        self.workspace
            .upgrade()
            .and_then(|workspace| {
                let workspace = workspace.read(cx);
                Some(workspace.active_item(cx)?.item_focus_handle(cx))
            })
            .filter(|focus_handle| focus_handle.is_rendered(window))
            .unwrap_or_else(|| self.focus_handle.clone())
    }

    fn render_items(
        &self,
        menu: Menu,
        focus_handle: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let menu_name = menu.name.clone();
        menu.items
            .into_iter()
            .enumerate()
            .flat_map(|(index, item)| match item {
                MenuItem::Action {
                    name,
                    action,
                    checked,
                    disabled,
                    ..
                } => {
                    let binding = KeyBinding::for_action_in(action.as_ref(), focus_handle, cx);
                    vec![
                        ui::ListItem::new(format!("more-{menu_name}-{index}"))
                            .inset(true)
                            .rounded()
                            .disabled(disabled)
                            .toggle_state(checked)
                            .child(
                                Label::new(name)
                                    .when(disabled, |label| label.color(Color::Disabled)),
                            )
                            .end_slot(binding)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run(action.as_ref(), window, cx);
                            }))
                            .into_any_element(),
                    ]
                }
                MenuItem::Submenu(submenu) => {
                    let label = section_label(submenu.name.clone());
                    std::iter::once(div().px_2().pt_2().child(label).into_any_element())
                        .chain(self.render_items(submenu, focus_handle, cx))
                        .collect()
                }
                MenuItem::Separator | MenuItem::SystemMenu(_) => Vec::new(),
            })
            .collect()
    }
}

impl Focusable for MorePage {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MorePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus_handle = self.command_focus_handle(window, cx);
        let columns = cx
            .get_menus()
            .unwrap_or_default()
            .into_iter()
            .map(|menu| {
                v_flex()
                    .w(COLUMN_WIDTH)
                    .gap_0p5()
                    .child(
                        div()
                            .px_2()
                            .pb_1()
                            .child(Headline::new(menu.name.clone()).size(HeadlineSize::Small)),
                    )
                    .children(self.render_items(menu, &focus_handle, cx))
            })
            .collect::<Vec<_>>();

        page(
            "more-page",
            PAGE_WIDTH,
            v_flex().gap_6().child(heading("More")).child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_x_6()
                    .gap_y_8()
                    .children(columns),
            ),
        )
        .track_focus(&self.focus_handle)
    }
}
