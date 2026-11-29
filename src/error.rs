use nvenc::sys::result::AsyncNVencError;
use windows_capture::capture::CaptureControlError;
use windows_capture::capture::GraphicsCaptureApiError;

use std::sync::mpsc::{RecvError, SendError};

pub use nvenc::sys::result::NVencError;
pub use windows::{Win32::Foundation::WIN32_ERROR, core::Error as WindowsError};
pub use windows_capture::{
    capture::{CaptureControlError as ControlError, GraphicsCaptureApiError as WgcError},
    monitor::Error as MonitorError,
};

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("Device does not support H.264 encoding")]
    UnsupportedCodec,

    #[error("Windows error: {0}")]
    Windows(#[from] windows::core::Error),

    #[error("Win32 error: {0:?}")]
    Win32(windows::Win32::Foundation::WIN32_ERROR),

    #[error("NVENC error: {0:?}")]
    NVEnc(#[from] NVencError),

    #[error("The other end of an MPSC channel disconnected")]
    ChannelDisconnected,

    #[error(transparent)]
    Wgc(GraphicsCaptureApiError<Nothing>),

    #[error("Error encountered while controlling capture")]
    CaptureControl(CaptureControlError<Nothing>),

    #[error(transparent)]
    Monitor(#[from] windows_capture::monitor::Error),
}

impl From<AsyncNVencError> for Error {
    fn from(value: AsyncNVencError) -> Self {
        match value {
            AsyncNVencError::NVenc(err) => Self::NVEnc(err),
            AsyncNVencError::Windows(err) => Self::Windows(err),
            AsyncNVencError::Win32(err) => Self::Win32(err),
        }
    }
}

impl<T> From<SendError<T>> for Error {
    fn from(_value: SendError<T>) -> Self {
        Self::ChannelDisconnected
    }
}

impl From<RecvError> for Error {
    fn from(_value: RecvError) -> Self {
        Self::ChannelDisconnected
    }
}

impl From<GraphicsCaptureApiError<Error>> for Error {
    fn from(value: GraphicsCaptureApiError<Error>) -> Self {
        // Not doing 'use GraphicsCaptureApiError::*' because it is ambiguous.
        use GraphicsCaptureApiError as G;
        Self::Wgc(match value {
            // Need to create a new GraphicsCaptureApiError<()> to get rid of the <Error> generic param.
            G::FailedToJoinThread => G::FailedToJoinThread,
            G::FailedToInitWinRT => G::FailedToInitWinRT,
            G::FailedToCreateDispatcherQueueController => {
                G::FailedToCreateDispatcherQueueController
            }
            G::FailedToShutdownDispatcherQueue => G::FailedToShutdownDispatcherQueue,
            G::FailedToSetDispatcherQueueCompletedHandler => {
                G::FailedToSetDispatcherQueueCompletedHandler
            }
            G::FailedToRunMessageLoop => G::FailedToRunMessageLoop,
            G::FailedToStartCaptureThread => G::FailedToStartCaptureThread,
            G::ItemConvertFailed => G::ItemConvertFailed,
            G::DirectXError(err) => G::DirectXError(err),
            G::GraphicsCaptureApiError(err) => G::GraphicsCaptureApiError(err),
            G::NewHandlerError(err) => return err,
            G::FrameHandlerError(err) => return err,
        })
    }
}

impl From<CaptureControlError<Error>> for Error {
    fn from(value: CaptureControlError<Error>) -> Self {
        use CaptureControlError::*;
        Self::CaptureControl(match value {
            // Need to create a new CaptureControlError<()> to get rid of the <Error> generic param.
            FailedToJoinThread => FailedToJoinThread,
            ThreadHandleIsTaken => ThreadHandleIsTaken,
            FailedToPostThreadMessage => FailedToPostThreadMessage,
            StoppedHandlerError(err) => return err,
            GraphicsCaptureApiError(err) => return err.into(),
        })
    }
}

/// Helper used by [Error] because a generic parameter that implements \
/// [Debug](std::fmt::Debug) and [Display](std::fmt::Display) is needed.
#[derive(Debug)]
pub struct Nothing;

impl std::fmt::Display for Nothing {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("nothing")
    }
}
