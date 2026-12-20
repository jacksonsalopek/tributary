use super::{Graph, MixerNode, Setting, StreamControls};
use anyhow::{Context, Result};
use pipewire as pw;
use pw::spa::{
    param::{ParamInfoFlags, ParamType},
    pod::{Pod, PodObject, Property, Value, object, serialize::PodSerializer},
    sys,
    utils::{Id, SpaTypes, result::AsyncSeq},
};
use std::{
    cell::{Ref, RefCell},
    collections::BTreeMap,
    io::Cursor,
    rc::Rc,
};

// ALSA and Bluetooth hardware can expose the desktop volume on the active
// device Route. Software sinks and devices without routes use the node Props.
pub(in crate::engine) struct MixerDevice {
    _listener: pw::device::DeviceListener,
    _done: pw::core::Listener,
    proxy: Rc<pw::device::Device>,
    routes: Rc<RefCell<DeviceRoutes>>,
}

#[derive(Default)]
struct DeviceRoutes {
    flags: Option<ParamInfoFlags>,
    requested: bool,
    pending: Option<AsyncSeq>,
    by_profile: BTreeMap<(i32, Option<u32>), Route>,
}

pub(super) struct Route {
    index: i32,
    profile_device: i32,
    seen: Option<AsyncSeq>,
    controls: StreamControls,
}

impl DeviceRoutes {
    fn writable(&self) -> bool {
        self.flags
            .is_some_and(|f| f.contains(ParamInfoFlags::READWRITE))
    }

    fn info(&mut self, write_permission: bool, mut flags: ParamInfoFlags) -> bool {
        if !write_permission {
            flags.remove(ParamInfoFlags::WRITE);
        }
        if self.flags.replace(flags) == Some(flags) {
            return false;
        }
        // Some devices deliver only the initial Route to subscribers, then
        // toggle SERIAL for every volume, mute or pan change. Read the actual
        // values again while keeping the last confirmed controls usable.
        self.requested = flags.contains(ParamInfoFlags::READ);
        if !self.writable() {
            for route in self.by_profile.values_mut() {
                route.seen = None;
            }
        }
        true
    }

    fn refresh(&mut self, read: impl FnOnce() -> Option<AsyncSeq>) {
        // One enumeration in flight, with at most one follow-up for a burst.
        if self.pending.is_none() && std::mem::take(&mut self.requested) {
            self.pending = read();
        }
    }

    fn finish(&mut self, seq: AsyncSeq) -> bool {
        if self.pending != Some(seq) {
            return false;
        }
        self.pending = None;
        // A profile may have disappeared, even if there were no rows at all.
        for route in self.by_profile.values_mut() {
            if route.seen != Some(seq) {
                route.seen = None;
            }
        }
        true
    }

    fn observe(&mut self, obj: &PodObject) -> bool {
        let Some(seq) = self.pending else {
            return false;
        };
        let int = |key| obj.find_prop(Id(key))?.value().get_int().ok();
        let (Some(index), Some(profile_device), Some(props)) = (
            int(sys::SPA_PARAM_ROUTE_index),
            int(sys::SPA_PARAM_ROUTE_device),
            obj.find_prop(Id(sys::SPA_PARAM_ROUTE_props))
                .and_then(|p| p.value().as_object().ok()),
        ) else {
            return false;
        };
        let direction = obj
            .find_prop(Id(sys::SPA_PARAM_ROUTE_direction))
            .and_then(|p| p.value().get_id().ok())
            .map(|id| id.0);
        let writable = self.writable();
        let route = self
            .by_profile
            .entry((profile_device, direction))
            .or_insert_with(|| Route {
                index,
                profile_device,
                seen: None,
                controls: StreamControls::default(),
            });
        if route.index != index {
            route.index = index;
            route.controls = StreamControls::default();
        }
        route.seen = writable.then_some(seq);
        route.controls.observe(props);
        true
    }
}

impl Route {
    fn update(&self, setting: Setting) -> Result<Value> {
        Ok(Value::Object(object!(
            SpaTypes::ObjectParamRoute,
            ParamType::Route,
            Property::new(sys::SPA_PARAM_ROUTE_index, Value::Int(self.index)),
            Property::new(sys::SPA_PARAM_ROUTE_device, Value::Int(self.profile_device)),
            Property::new(
                sys::SPA_PARAM_ROUTE_props,
                self.controls.properties(setting)?
            ),
            Property::new(sys::SPA_PARAM_ROUTE_save, Value::Bool(true))
        )))
    }
}

impl MixerDevice {
    pub(in crate::engine) fn new(
        core: &pw::core::CoreRc,
        proxy: pw::device::Device,
        write_permission: bool,
        dirty: Rc<super::ControlChanges>,
    ) -> Self {
        let proxy = Rc::new(proxy);
        let read = {
            let device = proxy.clone();
            let core = core.clone();
            move || {
                device.enum_params(0, Some(ParamType::Route), 0, u32::MAX);
                core.sync(0).ok()
            }
        };
        let routes = Rc::new(RefCell::new(DeviceRoutes::default()));
        let completed = routes.clone();
        let next = read.clone();
        let complete_dirty = dirty.clone();
        let done = core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE {
                    let mut routes = completed.borrow_mut();
                    if routes.finish(seq) {
                        routes.refresh(&next);
                        complete_dirty.mark();
                    }
                }
            })
            .register();
        let observed = routes.clone();
        let changed = routes.clone();
        let listener = proxy
            .add_listener_local()
            .info(move |info| {
                if !info
                    .change_mask()
                    .contains(pw::device::DeviceChangeMask::PARAMS)
                {
                    return;
                }
                let route_flags = info
                    .params()
                    .iter()
                    .find(|p| p.id() == ParamType::Route)
                    .map_or(ParamInfoFlags::empty(), |p| p.flags());
                let mut routes = changed.borrow_mut();
                if routes.info(write_permission, route_flags) {
                    routes.refresh(&read);
                    if !routes.writable() {
                        dirty.mark();
                    }
                }
            })
            .param(move |_, _, _, _, pod| {
                let Some(obj) = pod.and_then(|p| p.as_object().ok()) else {
                    return;
                };
                observed.borrow_mut().observe(obj);
            })
            .register();
        Self {
            _listener: listener,
            _done: done,
            proxy,
            routes,
        }
    }
}

pub(super) enum EndpointControl<'a> {
    Node(&'a MixerNode),
    Route(&'a MixerDevice, Ref<'a, Route>),
}

impl Graph {
    pub(super) fn output_control(&self, id: u32) -> Option<EndpointControl<'_>> {
        self.endpoint_control(self.outputs.get(&id)?, sys::SPA_DIRECTION_OUTPUT)
    }

    pub(super) fn input_control(&self, id: u32) -> Option<EndpointControl<'_>> {
        self.endpoint_control(self.inputs.get(&id)?, sys::SPA_DIRECTION_INPUT)
    }

    fn endpoint_control<'a>(
        &'a self,
        node: &'a MixerNode,
        direction: u32,
    ) -> Option<EndpointControl<'a>> {
        if let Some((device_id, profile)) = node.route_device.get() {
            let device = self.devices.get(&device_id)?;
            if let Ok(route) = Ref::filter_map(device.routes.borrow(), |routes| {
                routes
                    .by_profile
                    .get(&(profile, Some(direction)))
                    .or_else(|| routes.by_profile.get(&(profile, None)))
            }) {
                return route.seen.map(|_| EndpointControl::Route(device, route));
            }
        }
        Some(EndpointControl::Node(node))
    }
}

impl EndpointControl<'_> {
    pub(super) fn status(&self) -> (Option<f32>, Option<bool>, Option<f32>) {
        match self {
            Self::Node(node) => node.controls.borrow().status(),
            Self::Route(_, route) => route.controls.status(),
        }
    }

    pub(super) fn apply(&self, setting: Setting) -> Result<()> {
        let (device, route) = match self {
            Self::Node(node) => return node.apply(setting),
            Self::Route(device, route) => (device, route),
        };
        let update = route.update(setting)?;
        let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &update)?;
        device.proxy.set_param(
            ParamType::Route,
            0,
            Pod::from_bytes(bytes.get_ref()).context("Invalid device route parameter")?,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw::spa::pod::ValueArray;

    fn stereo_route() -> Value {
        Value::Object(object!(
            SpaTypes::ObjectParamRoute,
            ParamType::Route,
            Property::new(sys::SPA_PARAM_ROUTE_index, Value::Int(7)),
            Property::new(sys::SPA_PARAM_ROUTE_device, Value::Int(2)),
            Property::new(
                sys::SPA_PARAM_ROUTE_props,
                Value::Object(object!(
                    SpaTypes::ObjectParamProps,
                    ParamType::Props,
                    Property::new(
                        sys::SPA_PROP_channelMap,
                        Value::ValueArray(ValueArray::Id(vec![
                            Id(sys::SPA_AUDIO_CHANNEL_FR),
                            Id(sys::SPA_AUDIO_CHANNEL_FL)
                        ]))
                    ),
                    Property::new(
                        sys::SPA_PROP_channelVolumes,
                        Value::ValueArray(ValueArray::Float(vec![0.25, 1.]))
                    ),
                    Property::new(sys::SPA_PROP_mute, Value::Bool(false))
                ))
            )
        ))
    }

    fn observe(routes: &mut DeviceRoutes, value: &Value) {
        let bytes = PodSerializer::serialize(Cursor::new(Vec::new()), value)
            .unwrap()
            .0
            .into_inner();
        assert!(routes.observe(Pod::from_bytes(&bytes).unwrap().as_object().unwrap()));
    }

    fn start_read(routes: &mut DeviceRoutes, n: i32) -> AsyncSeq {
        let flags = if n % 2 == 0 {
            ParamInfoFlags::READWRITE
        } else {
            ParamInfoFlags::READWRITE | ParamInfoFlags::SERIAL
        };
        assert!(routes.info(true, flags));
        assert!(!routes.info(true, flags));
        let seq = AsyncSeq::from_seq(n);
        routes.refresh(|| Some(seq));
        assert_eq!(routes.pending, Some(seq));
        seq
    }

    #[test]
    fn capture_and_playback_routes_can_share_a_profile_device() {
        let mut routes = DeviceRoutes::default();
        let seq = start_read(&mut routes, 0);
        for direction in [sys::SPA_DIRECTION_INPUT, sys::SPA_DIRECTION_OUTPUT] {
            let Value::Object(mut obj) = stereo_route() else {
                unreachable!()
            };
            obj.properties.push(Property::new(
                sys::SPA_PARAM_ROUTE_direction,
                Value::Id(Id(direction)),
            ));
            observe(&mut routes, &Value::Object(obj));
        }
        assert!(routes.finish(seq));
        assert_eq!(routes.by_profile.len(), 2);
        for direction in [sys::SPA_DIRECTION_INPUT, sys::SPA_DIRECTION_OUTPUT] {
            assert_eq!(routes.by_profile[&(2, Some(direction))].seen, Some(seq));
        }
    }

    #[test]
    fn serial_toggles_reread_pan_without_losing_master_controls() {
        let mut routes = DeviceRoutes::default();
        let initial = start_read(&mut routes, 0);
        observe(&mut routes, &stereo_route());
        assert!(routes.finish(initial));
        for (i, pan) in [-1., -0.5, 0., 0.5, 1., 0.].into_iter().enumerate() {
            let seq = start_read(&mut routes, i as i32 + 1);
            let route = &routes.by_profile[&(2, None)];
            assert!(route.seen.is_some(), "master unavailable during drag");
            let update = route.update(Setting::Balance(pan)).unwrap();
            observe(&mut routes, &update);
            assert!(routes.finish(seq));
            let route = &routes.by_profile[&(2, None)];
            assert_eq!(route.seen, Some(seq));
            assert_eq!(route.controls.status(), (Some(1.), Some(false), Some(pan)));
        }
    }

    #[test]
    fn burst_coalesces_and_a_missing_route_retires_only_after_the_reply() {
        let mut routes = DeviceRoutes::default();
        let first = start_read(&mut routes, 0);
        observe(&mut routes, &stereo_route());
        let mut flags = ParamInfoFlags::READWRITE;
        for _ in 0..100 {
            flags.toggle(ParamInfoFlags::SERIAL);
            assert!(routes.info(true, flags));
            routes.refresh(|| panic!("overlapping route reads"));
        }
        let next = AsyncSeq::from_seq(1);
        assert!(!routes.finish(next));
        assert!(routes.finish(first));
        routes.refresh(|| Some(next));
        assert_eq!(routes.pending, Some(next));
        assert_eq!(routes.by_profile[&(2, None)].seen, Some(first));
        assert!(routes.finish(next));
        assert_eq!(routes.by_profile[&(2, None)].seen, None);
        routes.refresh(|| panic!("redundant route read"));
    }

    #[test]
    fn permission_loss_invalidates_controls_even_with_a_read_in_flight() {
        for (allowed, flags) in [
            (true, ParamInfoFlags::READ),
            (true, ParamInfoFlags::empty()),
            (false, ParamInfoFlags::READWRITE),
        ] {
            let mut routes = DeviceRoutes::default();
            let seq = start_read(&mut routes, 0);
            observe(&mut routes, &stereo_route());
            assert!(routes.info(allowed, flags));
            assert_eq!(routes.by_profile[&(2, None)].seen, None);
            observe(&mut routes, &stereo_route());
            assert!(routes.finish(seq));
            assert_eq!(routes.by_profile[&(2, None)].seen, None);
            let seq = start_read(&mut routes, 1);
            assert_eq!(routes.by_profile[&(2, None)].seen, None);
            observe(&mut routes, &stereo_route());
            assert!(routes.finish(seq));
            assert_eq!(routes.by_profile[&(2, None)].seen, Some(seq));
        }
    }

    #[test]
    fn native_route_update_keeps_device_index_and_writes_one_property() {
        let mut routes = DeviceRoutes::default();
        start_read(&mut routes, 0);
        observe(&mut routes, &stereo_route());
        let route = &routes.by_profile[&(2, None)];
        assert_eq!(
            route.controls.status(),
            (Some(1.), Some(false), Some(-0.75))
        );
        assert_eq!(route.controls.balanced(0.5).unwrap(), [1., 0.5]);
        let mut changed = DeviceRoutes::default();
        start_read(&mut changed, 0);
        observe(&mut changed, &route.update(Setting::Volume(0.5)).unwrap());
        assert_eq!(changed.by_profile[&(2, None)].index, 7);
        assert_eq!(
            changed.by_profile[&(2, None)].controls.volumes,
            [0.125, 0.5]
        );
        assert_eq!(changed.by_profile[&(2, None)].controls.muted, None);
        let mut changed = DeviceRoutes::default();
        start_read(&mut changed, 0);
        observe(&mut changed, &route.update(Setting::Mute(true)).unwrap());
        assert_eq!(
            changed.by_profile[&(2, None)].controls.status(),
            (None, Some(true), None)
        );
    }
}
