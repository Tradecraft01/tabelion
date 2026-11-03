//! Stream the elements of a top-level JSON array one at a time (bounded memory).

use std::fmt;
use std::io::Read;
use std::marker::PhantomData;

use serde::de::{DeserializeOwned, Deserializer, SeqAccess, Visitor};

use super::{malformed, ImportError, Source};

struct Each<'a, T, F> {
    f: &'a mut F,
    err: &'a mut Option<ImportError>,
    _t: PhantomData<T>,
}

impl<'de, T, F> Visitor<'de> for Each<'_, T, F>
where
    T: DeserializeOwned,
    F: FnMut(T) -> Result<(), ImportError>,
{
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(item) = seq.next_element::<T>()? {
            if let Err(e) = (self.f)(item) {
                *self.err = Some(e);
                return Err(serde::de::Error::custom("stopped by the caller"));
            }
        }
        Ok(())
    }
}

/// Call `f` for each element of the array that is the whole of `r`.
pub(crate) fn for_each<R, T, F>(r: R, source: Source, mut f: F) -> Result<(), ImportError>
where
    R: Read,
    T: DeserializeOwned,
    F: FnMut(T) -> Result<(), ImportError>,
{
    let mut de = serde_json::Deserializer::from_reader(r);
    let mut err = None;
    let res = de.deserialize_seq(Each {
        f: &mut f,
        err: &mut err,
        _t: PhantomData,
    });
    if let Some(e) = err {
        return Err(e);
    }
    res.map_err(|e| match e.io_error_kind() {
        Some(_) => ImportError::Io(std::io::Error::other(e.to_string())),
        None => malformed(source, &e),
    })?;
    de.end().map_err(|e| malformed(source, &e))
}
