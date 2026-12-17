use crate::error::{Error, Result};
pub use async_hid::Device as DeviceInfo;
use async_hid::{AsyncHidRead, AsyncHidWrite, DeviceReaderWriter, HidBackend};
use async_io::{block_on, Timer};
use futures_lite::{future, StreamExt};
use std::{
    cell::RefCell,
    future::Future,
    time::{Duration, Instant},
};

pub fn single() -> Result<DeviceInfo> {
    block_on(async {
        let backend = HidBackend::default();
        let mut devices = backend
            .enumerate()
            .await
            .map_err(hid)?
            .filter(|d| d.usage_page == 0xf1d0 && d.usage_id == 1);
        let device = devices.next().await.ok_or(Error::Parse(
            "connect a USB FIDO2 key and check device permissions",
        ))?;
        if devices.next().await.is_some() {
            return Err(Error::Parse("connect only the intended FIDO2 key"));
        }
        Ok(device)
    })
}

fn hid(err: async_hid::HidError) -> Error {
    Error::Hid(err.to_string())
}

pub struct HidDevice {
    io: RefCell<DeviceReaderWriter>,
    deadline: Instant,
}

impl HidDevice {
    pub fn open(info: &DeviceInfo) -> Result<Self> {
        Ok(Self {
            io: RefCell::new(block_on(info.open()).map_err(hid)?),
            deadline: Instant::now() + Duration::from_secs(120),
        })
    }
    fn bounded<T>(
        &self,
        timeout: Duration,
        op: impl Future<Output = async_hid::HidResult<T>>,
    ) -> Result<T> {
        let deadline = self.deadline.min(Instant::now() + timeout);
        block_on(future::or(
            async {
                Timer::at(deadline).await;
                Err(Error::Parse("FIDO2 operation timed out"))
            },
            async { op.await.map_err(hid) },
        ))
    }
    pub fn write(&self, buf: &[u8]) -> Result<usize> {
        self.bounded(
            Duration::from_secs(5),
            self.io.borrow_mut().1.write_output_report(buf),
        )?;
        Ok(buf.len())
    }
    pub fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize> {
        self.bounded(
            Duration::from_millis(ms as u64),
            self.io.borrow_mut().0.read_input_report(buf),
        )
    }
}
