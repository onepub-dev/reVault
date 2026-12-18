use crate::error::{Error, Result};
pub use async_hid::Device as DeviceInfo;
use async_hid::{AsyncHidRead, AsyncHidWrite, DeviceReaderWriter};
use async_io::{block_on, Timer};
use futures_lite::future;
use std::{
    cell::RefCell,
    future::Future,
    time::{Duration, Instant},
};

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
