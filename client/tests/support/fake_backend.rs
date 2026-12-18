//! Тестовый аудиоадаптер: списки устройств, инжектируемые сбои
//! открытия и колбэки последней открытой сессии (тест кормит
//! «микрофон» и выкачивает «динамики»). Общий для приёмочных тестов
//! устройств (этап 09) и тестов настроек (этап 10).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use client::apps::audio::backend::{
    AudioBackend, AudioStream, CaptureCallback, ErrorCallback, PlaybackCallback, StreamErrorCode,
};
use client::apps::audio::devices::{DeviceEntry, StreamPlan};
use client::apps::audio::streams::AudioError;

/// Сбой, инжектируемый в открытие устройства по идентификатору.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeFailure {
    PermissionDenied,
    DeviceBusy,
    NotAvailable,
}

impl From<FakeFailure> for AudioError {
    fn from(failure: FakeFailure) -> Self {
        match failure {
            FakeFailure::PermissionDenied => AudioError::PermissionDenied,
            FakeFailure::DeviceBusy => AudioError::DeviceBusy,
            FakeFailure::NotAvailable => AudioError::DeviceNotFound,
        }
    }
}

/// Фейковый поток: деструктор уменьшает счётчик живых потоков.
struct FakeStream {
    live: Arc<AtomicUsize>,
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }
}

impl AudioStream for FakeStream {
    fn play(&self) -> Result<(), AudioError> {
        Ok(())
    }
}

/// Тестовый аудиоадаптер: списки устройств, инжектируемые сбои открытия
/// и колбэки последней открытой сессии.
pub struct FakeBackend {
    inputs: Mutex<Vec<DeviceEntry>>,
    outputs: Mutex<Vec<DeviceEntry>>,
    outputs_on_capture: Mutex<Option<Vec<DeviceEntry>>>,
    rejected_rates: Mutex<HashMap<String, u32>>,
    live: Arc<AtomicUsize>,
    failures: Mutex<HashMap<String, FakeFailure>>,
    /// Планы открытых потоков (идентификатор устройства, конфигурация):
    /// подтверждение согласованной конфигурации.
    opened_plans: Mutex<Vec<(String, StreamPlan)>>,
    capture_cb: Mutex<Option<CaptureCallback>>,
    playback_cb: Mutex<Option<PlaybackCallback>>,
    input_error_cb: Mutex<Option<ErrorCallback>>,
    output_error_cb: Mutex<Option<ErrorCallback>>,
}

impl FakeBackend {
    pub fn new(inputs: Vec<DeviceEntry>, outputs: Vec<DeviceEntry>) -> Self {
        Self {
            inputs: Mutex::new(inputs),
            outputs: Mutex::new(outputs),
            outputs_on_capture: Mutex::new(None),
            rejected_rates: Mutex::new(HashMap::new()),
            live: Arc::new(AtomicUsize::new(0)),
            failures: Mutex::new(HashMap::new()),
            opened_plans: Mutex::new(Vec::new()),
            capture_cb: Mutex::new(None),
            playback_cb: Mutex::new(None),
            input_error_cb: Mutex::new(None),
            output_error_cb: Mutex::new(None),
        }
    }

    pub fn live_streams(&self) -> usize {
        self.live.load(Ordering::Relaxed)
    }

    /// Заменить список устройств: имитация отключения гарнитуры.
    pub fn set_inputs(&self, entries: Vec<DeviceEntry>) {
        *self.inputs.lock().expect("inputs") = entries;
    }

    pub fn change_outputs_on_capture(&self, outputs: Vec<DeviceEntry>) {
        *self.outputs_on_capture.lock().unwrap() = Some(outputs);
    }

    pub fn reject_rate(&self, device_id: &str, rate: u32) {
        self.rejected_rates
            .lock()
            .unwrap()
            .insert(device_id.into(), rate);
    }

    pub fn fail_open(&self, device_id: &str, failure: FakeFailure) {
        self.failures
            .lock()
            .expect("failures")
            .insert(device_id.to_string(), failure);
    }

    /// Скормить «микрофонные» сэмплы колбэку захвата текущей сессии.
    pub fn feed_capture(&self, samples: &[i16]) {
        if let Some(cb) = self.capture_cb.lock().expect("capture cb").as_mut() {
            cb(samples);
        }
    }

    /// Выкачать «динамики»: колбэк воспроизведения текущей сессии
    /// заполняет буфер сэмплами из кольца миксера.
    pub fn pump_playback(&self, buffer: &mut [i16]) {
        if let Some(cb) = self.playback_cb.lock().expect("playback cb").as_mut() {
            cb(buffer);
        }
    }

    /// Потеря устройства: рабочий поток сессии получит этот код.
    pub fn trigger_input_error(&self, code: StreamErrorCode) {
        if let Some(cb) = self.input_error_cb.lock().expect("input error cb").as_mut() {
            cb(code.into());
        }
    }

    pub fn trigger_output_error(&self, code: StreamErrorCode) {
        if let Some(cb) = self
            .output_error_cb
            .lock()
            .expect("output error cb")
            .as_mut()
        {
            cb(code.into());
        }
    }

    /// План последнего открытого потока устройства.
    pub fn last_plan_for(&self, device_id: &str) -> Option<StreamPlan> {
        self.opened_plans
            .lock()
            .expect("plans")
            .iter()
            .rev()
            .find(|(id, _)| id == device_id)
            .map(|(_, plan)| *plan)
    }

    fn failure_for(&self, device_id: &str) -> Option<FakeFailure> {
        self.failures
            .lock()
            .expect("failures")
            .get(device_id)
            .copied()
    }
}

impl AudioBackend for FakeBackend {
    fn input_devices(&self) -> Result<Vec<DeviceEntry>, AudioError> {
        Ok(self.inputs.lock().expect("inputs").clone())
    }

    fn output_devices(&self) -> Result<Vec<DeviceEntry>, AudioError> {
        Ok(self.outputs.lock().expect("outputs").clone())
    }

    fn open_input(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: CaptureCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        if let Some(failure) = self.failure_for(&device.id) {
            return Err(failure.into());
        }
        if self.rejected_rates.lock().unwrap().get(&device.id) == Some(&plan.rate) {
            return Err(AudioError::UnsupportedFormat);
        }
        self.opened_plans
            .lock()
            .expect("plans")
            .push((device.id.clone(), *plan));
        if let Some(outputs) = self.outputs_on_capture.lock().unwrap().take() {
            *self.outputs.lock().unwrap() = outputs;
        }
        *self.capture_cb.lock().expect("capture cb") = Some(on_samples);
        *self.input_error_cb.lock().expect("input error cb") = Some(on_error);
        self.live.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(FakeStream {
            live: self.live.clone(),
        }))
    }

    fn open_output(
        &self,
        device: &DeviceEntry,
        plan: &StreamPlan,
        on_samples: PlaybackCallback,
        on_error: ErrorCallback,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        if let Some(failure) = self.failure_for(&device.id) {
            return Err(failure.into());
        }
        if self.rejected_rates.lock().unwrap().get(&device.id) == Some(&plan.rate) {
            return Err(AudioError::UnsupportedFormat);
        }
        self.opened_plans
            .lock()
            .expect("plans")
            .push((device.id.clone(), *plan));
        *self.playback_cb.lock().expect("playback cb") = Some(on_samples);
        *self.output_error_cb.lock().expect("output error cb") = Some(on_error);
        self.live.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(FakeStream {
            live: self.live.clone(),
        }))
    }
}
