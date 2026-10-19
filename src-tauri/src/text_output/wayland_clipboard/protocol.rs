//! ext/wlr wire adapters share one selection policy in `helper::State`.
use super::helper::State;
use std::os::fd::BorrowedFd;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client as ext;
use wayland_protocols_wlr::data_control::v1::client as wlr;

#[derive(Clone)]
pub(super) enum Manager {
    Ext(ext::ext_data_control_manager_v1::ExtDataControlManagerV1),
    Wlr(wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1),
}
pub(super) enum Device {
    Ext(ext::ext_data_control_device_v1::ExtDataControlDeviceV1),
    Wlr(wlr::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1),
}
pub(super) enum Source {
    Ext(ext::ext_data_control_source_v1::ExtDataControlSourceV1),
    Wlr(wlr::zwlr_data_control_source_v1::ZwlrDataControlSourceV1),
}
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Offer {
    Ext(ext::ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}
impl Manager {
    pub fn device(&self, seat: &wl_seat::WlSeat, qh: &QueueHandle<State>) -> Device {
        match self {
            Self::Ext(v) => Device::Ext(v.get_data_device(seat, qh, ())),
            Self::Wlr(v) => Device::Wlr(v.get_data_device(seat, qh, ())),
        }
    }
    pub fn source(&self, qh: &QueueHandle<State>, generation: u64) -> Source {
        match self {
            Self::Ext(v) => Source::Ext(v.create_data_source(qh, generation)),
            Self::Wlr(v) => Source::Wlr(v.create_data_source(qh, generation)),
        }
    }
    pub fn capability(&self) -> u16 {
        match self {
            Self::Ext(_) => 1,
            Self::Wlr(_) => 2,
        }
    }
}
impl Device {
    pub fn set(&self, source: &Source) {
        match (self, source) {
            (Self::Ext(d), Source::Ext(s)) => d.set_selection(Some(s)),
            (Self::Wlr(d), Source::Wlr(s)) => d.set_selection(Some(s)),
            _ => unreachable!("one negotiated Wayland data-control protocol"),
        }
    }
}
impl Source {
    pub fn offer(&self, mime: &str) {
        match self {
            Self::Ext(s) => s.offer(mime.into()),
            Self::Wlr(s) => s.offer(mime.into()),
        }
    }
    pub fn destroy(&self) {
        match self {
            Self::Ext(s) => s.destroy(),
            Self::Wlr(s) => s.destroy(),
        }
    }
}
impl Offer {
    pub fn receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        match self {
            Self::Ext(s) => s.receive(mime.into(), fd),
            Self::Wlr(s) => s.receive(mime.into(), fd),
        }
    }
    pub fn destroy(&self) {
        match self {
            Self::Ext(s) => s.destroy(),
            Self::Wlr(s) => s.destroy(),
        }
    }
}
impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if state.globals.len() >= 4096 || interface.len() > 256 {
                    state.failed = Some("Wayland global inventory exceeded its limit.".into());
                } else {
                    state.globals.push((name, interface, version));
                }
            }
            wl_registry::Event::GlobalRemove { name } if state.seat_id == Some(name) => {
                state.failed = Some("The Wayland clipboard seat was removed.".into());
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_callback::WlCallback, u64> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        id: &u64,
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        state.synced(*id, conn, qh);
    }
}
// Generated interface modules use snake_case names and PascalCase types.
macro_rules! impl_protocol {
    ($root:ident,$mgrmod:ident,$mgr:ident,$devmod:ident,$dev:ident,$srcmod:ident,$src:ident,$offmod:ident,$off:ident,$variant:ident) => {
        impl Dispatch<$root::$mgrmod::$mgr,()> for State {
            fn event(_:&mut Self,_:&$root::$mgrmod::$mgr,_:<$root::$mgrmod::$mgr as Proxy>::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {}
        }
        impl Dispatch<$root::$devmod::$dev,()> for State {
            fn event(state:&mut Self,_:&$root::$devmod::$dev,event:<$root::$devmod::$dev as Proxy>::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
                match event {
                    $root::$devmod::Event::DataOffer {id}=>{state.offer(Offer::$variant(id));}
                    $root::$devmod::Event::Selection {id}=>state.selection(id.map(Offer::$variant)),
                    $root::$devmod::Event::PrimarySelection {id:Some(id)}=>state.discard_offer(Offer::$variant(id)),
                    $root::$devmod::Event::Finished=>{state.failed=Some("The compositor ended clipboard access.".into());}
                    _=>{}
                }
            }
            wayland_client::event_created_child!(State,$root::$devmod::$dev,[0=>($root::$offmod::$off,())]);
        }
        impl Dispatch<$root::$srcmod::$src,u64> for State {
            fn event(state:&mut Self,_:&$root::$srcmod::$src,event:<$root::$srcmod::$src as Proxy>::Event,generation:&u64,_:&Connection,_:&QueueHandle<Self>) {
                match event {
                    $root::$srcmod::Event::Send {mime_type,fd}=>state.send(*generation,&mime_type,fd),
                    $root::$srcmod::Event::Cancelled=>state.lost(*generation),
                    _=>{}
                }
            }
        }
        impl Dispatch<$root::$offmod::$off,()> for State {
            fn event(state:&mut Self,proxy:&$root::$offmod::$off,event:<$root::$offmod::$off as Proxy>::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
                if let $root::$offmod::Event::Offer {mime_type}=event { state.format(Offer::$variant(proxy.clone()), mime_type); }
            }
        }
    };
}
impl_protocol!(
    ext,
    ext_data_control_manager_v1,
    ExtDataControlManagerV1,
    ext_data_control_device_v1,
    ExtDataControlDeviceV1,
    ext_data_control_source_v1,
    ExtDataControlSourceV1,
    ext_data_control_offer_v1,
    ExtDataControlOfferV1,
    Ext
);
impl_protocol!(
    wlr,
    zwlr_data_control_manager_v1,
    ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1,
    ZwlrDataControlDeviceV1,
    zwlr_data_control_source_v1,
    ZwlrDataControlSourceV1,
    zwlr_data_control_offer_v1,
    ZwlrDataControlOfferV1,
    Wlr
);

pub(super) fn bind(
    state: &mut State,
    registry: &wl_registry::WlRegistry,
    qh: &QueueHandle<State>,
) -> super::Result<()> {
    let seat = state
        .globals
        .iter()
        .filter(|(_, name, _)| name == "wl_seat")
        .min_by_key(|(id, _, _)| id)
        .ok_or("The Wayland compositor has no clipboard seat.")?;
    state.seat_id = Some(seat.0);
    let seat: wl_seat::WlSeat = registry.bind(seat.0, seat.2.min(7), qh, ());
    let manager = if let Some((id, _, version)) = state
        .globals
        .iter()
        .find(|(_, name, _)| name == "ext_data_control_manager_v1")
    {
        Manager::Ext(registry.bind(*id, (*version).min(1), qh, ()))
    } else if let Some((id, _, version)) = state
        .globals
        .iter()
        .find(|(_, name, _)| name == "zwlr_data_control_manager_v1")
    {
        Manager::Wlr(registry.bind(*id, (*version).min(2), qh, ()))
    } else {
        return Err("The compositor does not provide ext/wlr data-control. An XWayland clipboard bridge is required on this desktop.".into());
    };
    state.device = Some(manager.device(&seat, qh));
    state.manager = Some(manager);
    Ok(())
}
