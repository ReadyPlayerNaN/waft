//! A session-local window switcher and output scale menu. Both shells expose the
//! same menu model and actions to GTK (and desktop accessibility clients).
use std::rc::Rc;
use adw::prelude::*;
use gtk::{gio,glib};
use waft_client::{EntityStore,EntityActionCallback};
use waft_protocol::{Urn,entity::{window,display}};

pub fn build(app:&adw::Application,store:&Rc<EntityStore>,cb:&EntityActionCallback,labels:[String;3])->gtk::MenuButton{
    let [title,windows,outputs]=labels;
    let root=gio::Menu::new();let win=gio::Menu::new();let out=gio::Menu::new();root.append_section(Some(&windows),&win);root.append_section(Some(&outputs),&out);
    let bar=gio::Menu::new();bar.append_submenu(Some(&title),&root);app.set_menubar(Some(&bar));
    let focus=gio::SimpleAction::new("session-focus",Some(glib::VariantTy::STRING));focus.connect_activate({let store=Rc::downgrade(store);let cb=cb.clone();move|_,v|{if let Some(urn)=v.and_then(|v|v.str()).and_then(|s|Urn::parse(s).ok()) && store.upgrade().and_then(|s|s.get_entity_typed::<window::Window>(&urn)).is_some(){cb(urn,"focus".into(),serde_json::Value::Null);}}});app.add_action(&focus);
    let scale=gio::SimpleAction::new("session-scale",Some(&<(String,u32)>::static_variant_type()));scale.connect_activate({let store=Rc::downgrade(store);let cb=cb.clone();move|_,v|{if let Some((id,pct))=v.and_then(gtk::glib::Variant::get::<(String,u32)>) && let Ok(urn)=Urn::parse(&id) && (25..=400).contains(&pct) && store.upgrade().and_then(|s|s.get_entity_typed::<display::DisplayOutput>(&urn)).is_some(){cb(urn,"set-scale".into(),serde_json::json!({"value":pct as f64/100.}));}}});app.add_action(&scale);
    let refresh={let store=Rc::downgrade(store);move||{let Some(s)=store.upgrade() else{return};let mut rows=s.get_entities_typed::<window::Window>(window::ENTITY_TYPE);rows.sort_by(|a,b|a.0.as_str().cmp(b.0.as_str()));win.remove_all();for (urn,w) in rows{let item=gio::MenuItem::new(Some(&w.title),None);item.set_action_and_target_value(Some("app.session-focus"),Some(&urn.as_str().to_variant()));win.append_item(&item);}}};store.subscribe_type(window::ENTITY_TYPE,refresh.clone());glib::idle_add_local_once(refresh);
    let refresh={let store=Rc::downgrade(store);move||{let Some(s)=store.upgrade()else{return};let mut rows=s.get_entities_typed::<display::DisplayOutput>(display::DISPLAY_OUTPUT_ENTITY_TYPE);rows.sort_by(|a,b|a.0.as_str().cmp(b.0.as_str()));out.remove_all();for(urn,d) in rows{let scales=gio::Menu::new();for pct in [100u32,125,150,175,200]{let item=gio::MenuItem::new(Some(&format!("{pct}%")),None);item.set_action_and_target_value(Some("app.session-scale"),Some(&(urn.to_string(),pct).to_variant()));scales.append_item(&item);}out.append_submenu(Some(&format!("{} · {:.0}%",d.name,d.scale*100.)),&scales);}}};store.subscribe_type(display::DISPLAY_OUTPUT_ENTITY_TYPE,refresh.clone());glib::idle_add_local_once(refresh);
    gtk::MenuButton::builder().icon_name("video-display-symbolic").tooltip_text(title).menu_model(&root).build()
}
