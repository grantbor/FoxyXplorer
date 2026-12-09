//! An interactive overlay anchored to the actual text input layout. Unlike
//! a column under the toolbar, the popup never changes the map canvas size.
use crate::Message;
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer,
    widget::{Operation, Tree}};
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector};

type InputState = iced::widget::text_input::State<<Renderer as iced::advanced::text::Renderer>::Paragraph>;

pub(crate) struct Dropdown<'a> {
    pub input: Element<'a, Message>,
    pub clear: Element<'a, Message>,
    pub has_clear: bool,
    pub content: Element<'a, Message>,
    pub revision: u64,
    pub open: bool,
    pub enabled: bool,
}

impl Widget<Message,Theme,Renderer> for Dropdown<'_> {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<u64>()
    }
    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(self.revision)
    }
    fn children(&self) -> Vec<Tree> {
        let mut input=Tree::new(&self.input);
        // Resizing across the toolbar's scrollable/non-scrollable layout can
        // recreate the tree. Preserve the open input's keyboard ownership.
        if self.open && self.enabled { input.state.downcast_mut::<InputState>().focus(); }
        vec![input,Tree::new(&self.clear),Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        // The popup is a manually managed overlay child, not an ordinary
        // column. Discard its entire widget tree on a new revision. Keep the
        // text-input tree intact so typing/cursor/selection stay focused.
        let reset = *tree.state.downcast_ref::<u64>() != self.revision;
        tree.diff_children(&[self.input.as_widget(),self.clear.as_widget(),self.content.as_widget()]);
        if reset {
            tree.children[2] = Tree::new(&self.content);
            *tree.state.downcast_mut::<u64>() = self.revision;
        }
        if !self.open || !self.enabled {
            tree.children[0].state.downcast_mut::<InputState>().unfocus();
        }
    }
    fn size(&self) -> Size<Length> { self.input.as_widget().size() }
    fn size_hint(&self) -> Size<Length> { self.input.as_widget().size_hint() }
    fn layout(&mut self, tree:&mut Tree, renderer:&Renderer, limits:&layout::Limits) -> layout::Node {
        let input=self.input.as_widget_mut().layout(&mut tree.children[0],renderer,limits);
        let size=input.size();
        let clear=self.clear.as_widget_mut().layout(&mut tree.children[1],renderer,
            &layout::Limits::new(Size::ZERO,Size::new(22.0,22.0)))
            .move_to(Point::new((size.width-25.0).max(0.0),((size.height-22.0)/2.0).max(0.0)));
        layout::Node::with_children(size,vec![input,clear])
    }
    fn draw(&self,tree:&Tree,renderer:&mut Renderer,theme:&Theme,style:&renderer::Style,
        layout:Layout<'_>,cursor:mouse::Cursor,viewport:&Rectangle) {
        let mut children=layout.children();
        self.input.as_widget().draw(&tree.children[0],renderer,theme,style,children.next().unwrap(),cursor,viewport);
        self.clear.as_widget().draw(&tree.children[1],renderer,theme,style,children.next().unwrap(),cursor,viewport);
    }
    fn mouse_interaction(&self,tree:&Tree,layout:Layout<'_>,cursor:mouse::Cursor,
        viewport:&Rectangle,renderer:&Renderer) -> mouse::Interaction {
        let mut children=layout.children();
        let input=children.next().unwrap();
        let clear=children.next().unwrap();
        if self.has_clear && cursor.is_over(clear.bounds()) {
            self.clear.as_widget().mouse_interaction(&tree.children[1],clear,cursor,viewport,renderer)
        } else {
            self.input.as_widget().mouse_interaction(&tree.children[0],input,cursor,viewport,renderer)
        }
    }
    fn operate(&mut self,tree:&mut Tree,layout:Layout<'_>,renderer:&Renderer,operation:&mut dyn Operation) {
        let mut children=layout.children();
        self.input.as_widget_mut().operate(&mut tree.children[0],children.next().unwrap(),renderer,operation);
        self.clear.as_widget_mut().operate(&mut tree.children[1],children.next().unwrap(),renderer,operation);
    }
    fn update(&mut self,tree:&mut Tree,event:&Event,layout:Layout<'_>,cursor:mouse::Cursor,
        renderer:&Renderer,clipboard:&mut dyn Clipboard,shell:&mut Shell<'_,Message>,viewport:&Rectangle) {
        if !self.enabled { return; }
        let mut children=layout.children();
        let input_layout=children.next().unwrap();
        let clear_layout=children.next().unwrap();
        // Forward release events even after leaving the button so its pressed
        // state is reset. A click on the cross belongs only to that button,
        // not to the underlying text input or map.
        self.clear.as_widget_mut().update(&mut tree.children[1],event,clear_layout,cursor,renderer,clipboard,shell,viewport);
        let input=&mut tree.children[0];
        let was=input.state.downcast_ref::<InputState>().is_focused();
        if self.has_clear && cursor.is_over(clear_layout.bounds())
            && matches!(event,Event::Mouse(_)|Event::Touch(_)) {
            if matches!(event,Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                | Event::Touch(iced::touch::Event::FingerPressed { .. })) && !was {
                input.state.downcast_mut::<InputState>().focus();
                shell.publish(Message::GlobalSearchFocus(true));
            }
            // Preserve keyboard ownership and prevent a clear click/scroll
            // from reaching map-editing widgets beneath the toolbar.
            if matches!(event,Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_)) | Event::Touch(_)) {
                shell.capture_event();
            }
            return;
        }
        self.input.as_widget_mut().update(input,event,input_layout,cursor,renderer,clipboard,shell,viewport);
        let focused=input.state.downcast_ref::<InputState>().is_focused();
        // Escape is handled by the app's single keyboard dispatcher. Do not
        // publish a competing blur before that key message arrives.
        let escape=matches!(event,Event::Keyboard(iced::keyboard::Event::KeyPressed {key:iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),..}));
        if was!=focused && !(escape && self.open) {
            shell.publish(Message::GlobalSearchFocus(focused));
        }
        if was && matches!(event,Event::Keyboard(iced::keyboard::Event::KeyPressed{..})) {
            shell.capture_event();
        }
        if self.open && matches!(event,Event::Window(iced::window::Event::Unfocused)) {
            shell.publish(Message::GlobalSearchDismiss);
        }
    }
    fn overlay<'b>(&'b mut self,tree:&'b mut Tree,layout:Layout<'b>,_renderer:&Renderer,
        _viewport:&Rectangle,translation:Vector) -> Option<overlay::Element<'b,Message,Theme,Renderer>> {
        if !self.open || !self.enabled { return None; }
        let position=layout.position()+translation;
        let anchor=Rectangle {x:position.x,y:position.y,width:layout.bounds().width,height:layout.bounds().height};
        Some(overlay::Element::new(Box::new(Popup {anchor,content:&mut self.content,tree:&mut tree.children[2]})))
    }
}

struct Popup<'a,'b> {
    anchor: Rectangle,
    content: &'b mut Element<'a,Message>,
    tree: &'b mut Tree,
}

fn popup_limits(anchor:Rectangle,bounds:Size)->(Point,Size) {
    // Match the actual input width, including any toolbar layout constraints.
    let width=anchor.width.max(0.0).min(bounds.width.max(0.0));
    let top=(anchor.y+anchor.height+2.0).clamp(0.0,bounds.height.max(0.0));
    let height=440.0_f32.min((bounds.height-top).max(0.0));
    let x=anchor.x.clamp(0.0,(bounds.width-width).max(0.0));
    (Point::new(x,top),Size::new(width,height))
}

impl overlay::Overlay<Message,Theme,Renderer> for Popup<'_,'_> {
    fn layout(&mut self,renderer:&Renderer,bounds:Size)->layout::Node {
        let (position,size)=popup_limits(self.anchor,bounds);
        let limits=layout::Limits::new(Size::ZERO,size);
        self.content.as_widget_mut().layout(self.tree,renderer,&limits).move_to(position)
    }
    fn draw(&self,renderer:&mut Renderer,theme:&Theme,style:&renderer::Style,
        layout:Layout<'_>,cursor:mouse::Cursor) {
        self.content.as_widget().draw(self.tree,renderer,theme,style,layout,cursor,&layout.bounds());
    }
    fn update(&mut self,event:&Event,layout:Layout<'_>,cursor:mouse::Cursor,
        renderer:&Renderer,clipboard:&mut dyn Clipboard,shell:&mut Shell<'_,Message>) {
        let inside=cursor.is_over(layout.bounds());
        if matches!(event,Event::Mouse(mouse::Event::ButtonPressed(_)))
            && !inside && !cursor.is_over(self.anchor) {
            // A dismissal click must not accidentally create a waypoint or
            // edit a track on the map beneath the dropdown.
            shell.publish(Message::GlobalSearchDismiss);
            shell.capture_event();
            return;
        }
        self.content.as_widget_mut().update(self.tree,event,layout,cursor,renderer,clipboard,shell,&layout.bounds());
        if inside && matches!(event,Event::Mouse(_)|Event::Touch(_)) { shell.capture_event(); }
    }
    fn mouse_interaction(&self,layout:Layout<'_>,cursor:mouse::Cursor,renderer:&Renderer)->mouse::Interaction {
        self.content.as_widget().mouse_interaction(self.tree,layout,cursor,&layout.bounds(),renderer)
    }
    fn operate(&mut self,layout:Layout<'_>,renderer:&Renderer,operation:&mut dyn Operation) {
        self.content.as_widget_mut().operate(self.tree,layout,renderer,operation);
    }
    // Forward tooltip overlays of the popup's own children. Without this,
    // tooltip widgets inside the custom overlay never become visible.
    fn overlay<'a>(&'a mut self,layout:Layout<'a>,renderer:&Renderer)
        -> Option<overlay::Element<'a,Message,Theme,Renderer>> {
        self.content.as_widget_mut().overlay(self.tree,layout,renderer,&layout.bounds(),Vector::ZERO)
    }
    fn index(&self)->f32 { 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_matches_input_width_and_edges() {
        for width in [345.0,410.0] {
            let a=Rectangle{x:600.0,y:4.0,width,height:32.0};
            let (p,s)=popup_limits(a,Size::new(1100.0,720.0));
            assert_eq!(p,Point::new(a.x,38.0));
            assert_eq!(s,Size::new(a.width,440.0));
            assert_eq!(p.x+s.width,a.x+a.width);
        }
    }
    #[test]
    fn popup_is_below_field_and_clamped_to_window() {
        let a=Rectangle{x:900.0,y:4.0,width:410.0,height:32.0};
        let (p,s)=popup_limits(a,Size::new(1100.0,720.0));
        assert_eq!(p,Point::new(690.0,38.0)); assert_eq!(s,Size::new(410.0,440.0));
        let (p,s)=popup_limits(a,Size::new(320.0,200.0));
        assert_eq!(p,Point::new(0.0,38.0)); assert_eq!(s,Size::new(320.0,162.0));
        let (p,s)=popup_limits(Rectangle{x:-50.0,..a},Size::new(1100.0,720.0));
        assert_eq!(p,Point::new(0.0,38.0)); assert_eq!(s,Size::new(410.0,440.0));
    }
}
