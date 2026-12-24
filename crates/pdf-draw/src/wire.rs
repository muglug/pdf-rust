use pdf_core::{Bitmap, OpenError, PageColors, Region, Rotation, Shot};

/// What to ask a worker for.
#[derive(Debug, PartialEq)]
pub enum Request<'a> {
    /// Must come first, and once.
    Open {
        file: &'a [u8],
        password: &'a str,
        /// Draw exactly this file, and not with the layers a viewer shows at first.
        as_is: bool,
    },
    Draw(Shot),
    /// Do what reading everything on a page takes, to see that it can be done.
    Try(usize),
    Text(usize),
}

#[derive(Debug)]
pub enum Reply {
    Done,
    NotOpened(OpenError),
    /// `None` when the page can't be drawn.
    Drawn(Option<Bitmap>),
    Text(String),
    /// The request makes no sense, or not now.
    Refused,
}

const ROTATIONS: [Rotation; 4] = [
    Rotation::None,
    Rotation::Quarter,
    Rotation::Half,
    Rotation::ThreeQuarter,
];
const ERRORS: [OpenError; 4] = [
    OpenError::PasswordNeeded,
    OpenError::WrongPassword,
    OpenError::Encryption,
    OpenError::Invalid,
];

/// Where a value is in a list with all there are.
fn index<T: PartialEq>(all: &[T], value: &T) -> u8 {
    all.iter().position(|v| v == value).unwrap_or_default() as u8
}

/// Takes numbers off the start of some bytes.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> {
        self.array().map(|[b]| b)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
}

impl<'a> Request<'a> {
    pub fn write(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let page = |out: &mut Vec<u8>, page: usize| {
            out.extend(u32::try_from(page).unwrap_or(u32::MAX).to_le_bytes());
        };
        match self {
            Self::Open {
                file,
                password,
                as_is,
            } => {
                out.reserve_exact(file.len() + password.len() + 6);
                out.extend([0, u8::from(*as_is)]);
                out.extend((password.len() as u32).to_le_bytes());
                out.extend(password.as_bytes());
                out.extend(*file);
            }
            Self::Draw(shot) => {
                out.push(1);
                page(&mut out, shot.page);
                out.extend(shot.scale.to_le_bytes());
                out.push(index(&ROTATIONS, &shot.rotation));
                out.push(u8::from(shot.region.is_some()));
                if let Some(region) = shot.region {
                    out.extend(region.x.to_le_bytes());
                    out.extend(region.y.to_le_bytes());
                    out.extend(region.width.to_le_bytes());
                    out.extend(region.height.to_le_bytes());
                }
                out.push(u8::from(shot.colors.is_some()));
                if let Some(colors) = shot.colors {
                    out.extend(colors.text);
                    out.extend(colors.background);
                }
            }
            Self::Try(n) => {
                out.push(2);
                page(&mut out, *n);
            }
            Self::Text(n) => {
                out.push(3);
                page(&mut out, *n);
            }
        }
        out
    }

    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let mut from = Reader(bytes);
        Some(match from.byte()? {
            0 => {
                let as_is = from.byte()? != 0;
                let length = from.u32()? as usize;
                Self::Open {
                    as_is,
                    password: str::from_utf8(from.bytes(length)?).ok()?,
                    file: from.0,
                }
            }
            1 => {
                let page = from.u32()? as usize;
                let scale = f32::from_le_bytes(from.array()?);
                let rotation = *ROTATIONS.get(usize::from(from.byte()?))?;
                let region = if from.byte()? == 0 {
                    None
                } else {
                    Some(Region {
                        x: from.u32()?,
                        y: from.u32()?,
                        width: from.u16()?,
                        height: from.u16()?,
                    })
                };
                let colors = if from.byte()? == 0 {
                    None
                } else {
                    Some(PageColors {
                        text: from.array()?,
                        background: from.array()?,
                    })
                };
                Self::Draw(Shot {
                    page,
                    scale,
                    rotation,
                    region,
                    colors,
                })
            }
            2 => Self::Try(from.u32()? as usize),
            3 => Self::Text(from.u32()? as usize),
            _ => return None,
        })
    }
}

/// What kind of reply it is comes last, so that a drawing needn't be moved to read it.
impl Reply {
    pub fn write(self) -> Vec<u8> {
        match self {
            Self::Refused => vec![0],
            Self::Done => vec![1],
            Self::NotOpened(error) => vec![index(&ERRORS, &error), 2],
            Self::Drawn(None) => vec![3],
            Self::Drawn(Some(bitmap)) => {
                let mut out = bitmap.rgba;
                out.extend(bitmap.width.to_le_bytes());
                out.extend(bitmap.height.to_le_bytes());
                out.push(4);
                out
            }
            Self::Text(text) => {
                let mut out = text.into_bytes();
                out.push(5);
                out
            }
        }
    }

    pub fn read(mut bytes: Vec<u8>) -> Option<Self> {
        Some(match bytes.pop()? {
            0 => Self::Refused,
            1 => Self::Done,
            2 => Self::NotOpened(*ERRORS.get(usize::from(*bytes.first()?))?),
            3 => Self::Drawn(None),
            4 => {
                let end = bytes.len().checked_sub(8)?;
                let mut size = Reader(&bytes[end..]);
                let (width, height) = (size.u32()?, size.u32()?);
                bytes.truncate(end);
                if end as u64 != u64::from(width) * u64::from(height) * 4 {
                    return None;
                }
                Self::Drawn(Some(Bitmap {
                    width,
                    height,
                    rgba: bytes,
                }))
            }
            5 => Self::Text(String::from_utf8(bytes).ok()?),
            _ => return None,
        })
    }
}
