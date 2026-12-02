//! Reads the tensors of a TorchScript archive (`torch.jit.save`, e.g. big-lama.pt) by the names
//! `state_dict()` gives them (`generator.model.5.conv1.ffc.convl2l.weight`).
//!
//! The archive is a zip: `<name>/data.pkl` pickles the module tree (protocol 2: each module an
//! object whose BUILD state holds its attributes: tensors, flags and child modules), and each
//! tensor's storage is the raw little-endian file `<name>/data/<key>`, referred to by a
//! persistent id. Only what such files use is read; tensors other than float ones (counters like
//! batch norms' `num_batches_tracked`) are left out.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// A tensor: its shape and values (row-major).
#[derive(Clone, Debug)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
enum Obj {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Tuple(Vec<Obj>),
    List(Vec<Obj>),
    Dict(Vec<(Obj, Obj)>),
    /// A class from GLOBAL ("module name").
    Class(String),
    /// An object of a class (its name is not needed), with its BUILD state.
    Object(Box<Obj>),
    /// A storage from a persistent id: its data file's key and element type.
    Storage { key: String, kind: String },
    Tensor(usize),
    Mark,
}

/// Reads every float tensor in the archive at `path`.
pub fn read(path: &Path) -> Result<HashMap<String, Tensor>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: not a TorchScript archive ({e})", path.display()))?;
    let pkl = (0..zip.len())
        .filter_map(|i| zip.name_for_index(i).map(String::from))
        .find(|n| n.ends_with("/data.pkl") && n.matches('/').count() == 1)
        .ok_or("no data.pkl in the archive")?;
    let prefix = pkl.trim_end_matches("data.pkl").to_string();
    let mut bytes = Vec::new();
    zip.by_name(&pkl).map_err(|e| e.to_string())?.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let mut storages: HashMap<String, Vec<f32>> = HashMap::new();
    let mut tensors: Vec<Option<Tensor>> = Vec::new();
    let root = Unpickler { b: &bytes, at: 0, stack: Vec::new(), memo: HashMap::new() }.run(&mut |key: &str, kind: &str, size: &[usize], stride: &[usize], offset: usize| {
        if kind != "FloatStorage" {
            tensors.push(None);
            return Ok(tensors.len() - 1);
        }
        if !storages.contains_key(key) {
            let mut raw = Vec::new();
            zip.by_name(&format!("{prefix}data/{key}")).map_err(|e| format!("storage {key}: {e}"))?.read_to_end(&mut raw).map_err(|e| e.to_string())?;
            storages.insert(key.to_string(), raw.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect());
        }
        let s = &storages[key];
        let n: usize = size.iter().product();
        let mut data = Vec::with_capacity(n);
        let mut idx = vec![0usize; size.len()];
        for _ in 0..n {
            let at = offset + idx.iter().zip(stride).map(|(i, s)| i * s).sum::<usize>();
            data.push(*s.get(at).ok_or("a tensor reaches past its storage")?);
            for d in (0..idx.len()).rev() {
                idx[d] += 1;
                if idx[d] < size[d] {
                    break;
                }
                idx[d] = 0;
            }
        }
        tensors.push(Some(Tensor { shape: size.to_vec(), data }));
        Ok(tensors.len() - 1)
    })?;
    let mut out = HashMap::new();
    flatten(&root, "", &mut tensors, &mut out);
    Ok(out)
}

/// The tensors under a module object, by dotted attribute path.
fn flatten(o: &Obj, prefix: &str, tensors: &mut [Option<Tensor>], out: &mut HashMap<String, Tensor>) {
    let state = match o {
        Obj::Object(s) => s.as_ref(),
        other => other,
    };
    if let Obj::Dict(items) = state {
        for (k, v) in items {
            let Obj::Str(k) = k else { continue };
            let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
            match v {
                Obj::Tensor(i) => {
                    if let Some(t) = tensors[*i].take() {
                        out.insert(name, t);
                    }
                }
                Obj::Object(_) | Obj::Dict(_) => flatten(v, &name, tensors, out),
                _ => {}
            }
        }
    }
}

type MakeTensor<'a> = dyn FnMut(&str, &str, &[usize], &[usize], usize) -> Result<usize, String> + 'a;

struct Unpickler<'a> {
    b: &'a [u8],
    at: usize,
    stack: Vec<Obj>,
    memo: HashMap<u32, Obj>,
}

impl Unpickler<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.b.get(self.at..self.at + n).ok_or("the pickle ends early")?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn line(&mut self) -> Result<String, String> {
        let end = self.b[self.at..].iter().position(|&c| c == b'\n').ok_or("unterminated line")?;
        let s = String::from_utf8_lossy(&self.b[self.at..self.at + end]).into_owned();
        self.at += end + 1;
        Ok(s)
    }
    fn pop(&mut self) -> Result<Obj, String> {
        self.stack.pop().ok_or_else(|| "the pickle's stack runs empty".into())
    }
    fn pop_mark(&mut self) -> Result<Vec<Obj>, String> {
        let m = self.stack.iter().rposition(|o| matches!(o, Obj::Mark)).ok_or("no MARK")?;
        let items = self.stack.split_off(m + 1);
        self.stack.pop();
        Ok(items)
    }
    fn top(&mut self) -> Result<&mut Obj, String> {
        self.stack.last_mut().ok_or_else(|| "the pickle's stack is empty".into())
    }

    fn run(mut self, make: &mut MakeTensor) -> Result<Obj, String> {
        loop {
            let op = self.u8()?;
            match op {
                0x80 => {
                    self.u8()?; // PROTO
                }
                b'.' => return self.pop(), // STOP
                b'c' => {
                    // GLOBAL
                    let module = self.line()?;
                    let name = self.line()?;
                    self.stack.push(Obj::Class(format!("{module} {name}")));
                }
                b'q' => {
                    let i = self.u8()? as u32;
                    let t = self.top()?.clone();
                    self.memo.insert(i, t);
                }
                b'r' => {
                    let i = self.u32()?;
                    let t = self.top()?.clone();
                    self.memo.insert(i, t);
                }
                b'h' => {
                    let i = self.u8()? as u32;
                    self.stack.push(self.memo.get(&i).cloned().ok_or("BINGET of an unknown memo")?);
                }
                b'j' => {
                    let i = self.u32()?;
                    self.stack.push(self.memo.get(&i).cloned().ok_or("LONG_BINGET of an unknown memo")?);
                }
                b'(' => self.stack.push(Obj::Mark),
                b')' => self.stack.push(Obj::Tuple(Vec::new())),
                b't' => {
                    let items = self.pop_mark()?;
                    self.stack.push(Obj::Tuple(items));
                }
                0x85..=0x87 => {
                    let n = (op - 0x84) as usize;
                    let at = self.stack.len().checked_sub(n).ok_or("TUPLEn on a short stack")?;
                    let items = self.stack.split_off(at);
                    self.stack.push(Obj::Tuple(items));
                }
                b']' => self.stack.push(Obj::List(Vec::new())),
                b'a' => {
                    let v = self.pop()?;
                    if let Obj::List(l) = self.top()? {
                        l.push(v);
                    }
                }
                b'e' => {
                    let items = self.pop_mark()?;
                    if let Obj::List(l) = self.top()? {
                        l.extend(items);
                    }
                }
                b'}' => self.stack.push(Obj::Dict(Vec::new())),
                b's' => {
                    let v = self.pop()?;
                    let k = self.pop()?;
                    if let Obj::Dict(d) = self.top()? {
                        d.push((k, v));
                    }
                }
                b'u' => {
                    let items = self.pop_mark()?;
                    if let Obj::Dict(d) = self.top()? {
                        let mut it = items.into_iter();
                        while let (Some(k), Some(v)) = (it.next(), it.next()) {
                            d.push((k, v));
                        }
                    }
                }
                b'N' => self.stack.push(Obj::None),
                0x88 => self.stack.push(Obj::Bool(true)),
                0x89 => self.stack.push(Obj::Bool(false)),
                b'K' => {
                    let v = self.u8()?;
                    self.stack.push(Obj::Int(v as i64));
                }
                b'M' => {
                    let v = self.u16()?;
                    self.stack.push(Obj::Int(v as i64));
                }
                b'J' => {
                    let v = self.u32()? as i32;
                    self.stack.push(Obj::Int(v as i64));
                }
                0x8a => {
                    // LONG1
                    let n = self.u8()? as usize;
                    let bytes = self.take(n)?;
                    let mut v: i64 = 0;
                    for (i, b) in bytes.iter().enumerate().take(8) {
                        v |= (*b as i64) << (8 * i);
                    }
                    if n > 0 && n < 8 && bytes[n - 1] & 0x80 != 0 {
                        v -= 1 << (8 * n);
                    }
                    self.stack.push(Obj::Int(v));
                }
                b'G' => {
                    let v = f64::from_be_bytes(self.take(8)?.try_into().unwrap());
                    self.stack.push(Obj::Float(v));
                }
                b'X' => {
                    let n = self.u32()? as usize;
                    let s = String::from_utf8_lossy(self.take(n)?).into_owned();
                    self.stack.push(Obj::Str(s));
                }
                0x8c => {
                    let n = self.u8()? as usize;
                    let s = String::from_utf8_lossy(self.take(n)?).into_owned();
                    self.stack.push(Obj::Str(s));
                }
                b'Q' => {
                    // BINPERSID: ('storage', class, key, location, numel)
                    let pid = self.pop()?;
                    let Obj::Tuple(t) = pid else { return Err("a persistent id that is not a tuple".into()) };
                    let (Some(Obj::Class(kind)), Some(Obj::Str(key))) = (t.get(1), t.get(2)) else {
                        return Err("a persistent id that is not a storage".into());
                    };
                    let kind = kind.rsplit(' ').next().unwrap_or("").to_string();
                    self.stack.push(Obj::Storage { key: key.clone(), kind });
                }
                0x81 => {
                    // NEWOBJ: an empty object of the class
                    let _args = self.pop()?;
                    let class = self.pop()?;
                    if !matches!(class, Obj::Class(_)) {
                        return Err("NEWOBJ of a non-class".into());
                    }
                    self.stack.push(Obj::Object(Box::new(Obj::None)));
                }
                b'b' => {
                    // BUILD
                    let state = self.pop()?;
                    if let Obj::Object(s) = self.top()? {
                        **s = state;
                    }
                }
                b'R' => {
                    // REDUCE
                    let args = self.pop()?;
                    let f = self.pop()?;
                    let Obj::Class(f) = f else { return Err("REDUCE of a non-callable".into()) };
                    let Obj::Tuple(a) = args else { return Err("REDUCE without a tuple".into()) };
                    let o = match f.as_str() {
                        "torch._utils _rebuild_tensor_v2" | "torch._utils _rebuild_tensor" => {
                            let (Some(Obj::Storage { key, kind }), Some(Obj::Int(offset)), Some(Obj::Tuple(size)), Some(Obj::Tuple(stride))) =
                                (a.first(), a.get(1), a.get(2), a.get(3))
                            else {
                                return Err("a tensor rebuilt from unexpected arguments".into());
                            };
                            let ints = |v: &[Obj]| v.iter().map(|o| if let Obj::Int(i) = o { *i as usize } else { 0 }).collect::<Vec<_>>();
                            let (key, kind) = (key.clone(), kind.clone());
                            Obj::Tensor(make(&key, &kind, &ints(size), &ints(stride), *offset as usize)?)
                        }
                        "collections OrderedDict" => Obj::Dict(Vec::new()),
                        _ => Obj::Object(Box::new(Obj::Tuple(a))),
                    };
                    self.stack.push(o);
                }
                other => return Err(format!("pickle opcode 0x{other:02x} at byte {} is not supported", self.at - 1)),
            }
        }
    }
}
