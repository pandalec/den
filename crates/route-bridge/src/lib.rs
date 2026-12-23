mod codec;
mod helper;

pub use codec::{
    CodecError, Frame, FrameType, MAGIC, MAX_DATA_BYTES, MAX_ERROR_BYTES, read_frame, read_magic,
    write_frame, write_magic,
};
pub use helper::run;
