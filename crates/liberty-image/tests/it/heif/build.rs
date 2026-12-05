//! A HEIF writer for probe tests: `ftyp` and a `meta` box with `pitm`,
//! `iinf`, `iref` and `iprp` (ISO/IEC 23008-12), no `mdat`. The probe reads
//! headers only, so no coded image data is needed.

/// One image item: its id, type (`av01`, `hvc1`, `grid`, …) and the
/// 1-based indices of its properties in [`Heif::properties`].
pub(crate) struct Item {
    pub(crate) id: u32,
    pub(crate) kind: [u8; 4],
    pub(crate) properties: Vec<u16>,
}

/// Which optional wide field forms the file uses.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Widths {
    /// 32-bit item ids: `pitm`, `iref` and `ipma` version 1, `infe` version 3.
    pub(crate) ids: bool,
    /// `iinf` version 1: a 32-bit entry count.
    pub(crate) iinf_count: bool,
    /// `ipma` flag bit 0: 15-bit property indices, written with the
    /// essential bit set.
    pub(crate) indices: bool,
}

/// A HEIF file under construction.
pub(crate) struct Heif {
    pub(crate) major: [u8; 4],
    pub(crate) compatible: Vec<[u8; 4]>,
    pub(crate) primary: u32,
    pub(crate) items: Vec<Item>,
    /// Property boxes of `ipco`, in order (index 1 first).
    pub(crate) properties: Vec<Vec<u8>>,
    /// `(type, from, to…)`: one reference box each.
    pub(crate) references: Vec<([u8; 4], u32, Vec<u32>)>,
    pub(crate) widths: Widths,
}

impl Heif {
    /// A still image: item 1 of `kind` and `width × height`, under the
    /// `major` brand with `mif1` compatible.
    pub(crate) fn still(major: [u8; 4], kind: [u8; 4], width: u32, height: u32) -> Self {
        Self {
            major,
            compatible: vec![*b"mif1", major],
            primary: 1,
            items: vec![Item {
                id: 1,
                kind,
                properties: vec![1],
            }],
            properties: vec![ispe(width, height)],
            references: Vec::new(),
            widths: Widths::default(),
        }
    }

    /// Adds `property` to `ipco` and associates it with `item`.
    pub(crate) fn with_property(mut self, item: u32, property: Vec<u8>) -> Self {
        self.properties.push(property);
        let index = u16::try_from(self.properties.len()).unwrap();
        self.item(item).properties.push(index);
        self
    }

    /// Adds an alpha plane: item `id` with its own size and the auxiliary
    /// type `urn`, referenced to the primary item by `auxl`.
    pub(crate) fn with_auxiliary(mut self, id: u32, urn: &str) -> Self {
        self.items.push(Item {
            id,
            kind: *b"av01",
            properties: vec![1],
        });
        self.references.push((*b"auxl", id, vec![self.primary]));
        self.with_property(id, full(*b"auxC", 0, 0, &[urn.as_bytes(), b"\0"].concat()))
    }

    fn item(&mut self, id: u32) -> &mut Item {
        self.items.iter_mut().find(|item| item.id == id).unwrap()
    }

    /// The file's bytes.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        [self.ftyp(), boxed(*b"meta", &self.meta_body())].concat()
    }

    /// The `ftyp` box.
    pub(crate) fn ftyp(&self) -> Vec<u8> {
        let mut ftyp = self.major.to_vec();
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        for brand in &self.compatible {
            ftyp.extend_from_slice(brand);
        }
        boxed(*b"ftyp", &ftyp)
    }

    /// An item id in the file's width.
    fn id(&self, id: u32) -> Vec<u8> {
        if self.widths.ids {
            id.to_be_bytes().to_vec()
        } else {
            u16::try_from(id).unwrap().to_be_bytes().to_vec()
        }
    }

    /// The `meta` box's body (a full box, version 0).
    pub(crate) fn meta_body(&self) -> Vec<u8> {
        let version = u8::from(self.widths.ids);
        let mut meta = vec![0, 0, 0, 0];
        meta.extend(full(
            *b"hdlr",
            0,
            0,
            &[&[0; 4][..], b"pict", &[0; 13]].concat(),
        ));
        meta.extend(full(*b"pitm", version, 0, &self.id(self.primary)));
        meta.extend(self.iinf());
        if !self.references.is_empty() {
            let mut iref = Vec::new();
            for (kind, from, to) in &self.references {
                let mut body = self.id(*from);
                body.extend_from_slice(&u16::try_from(to.len()).unwrap().to_be_bytes());
                for &to in to {
                    body.extend(self.id(to));
                }
                iref.extend(boxed(*kind, &body));
            }
            meta.extend(full(*b"iref", version, 0, &iref));
        }
        let ipco = boxed(*b"ipco", &self.properties.concat());
        meta.extend(boxed(*b"iprp", &[ipco, self.ipma()].concat()));
        meta
    }

    fn iinf(&self) -> Vec<u8> {
        let count = u32::try_from(self.items.len()).unwrap();
        let mut iinf = if self.widths.iinf_count {
            count.to_be_bytes().to_vec()
        } else {
            u16::try_from(count).unwrap().to_be_bytes().to_vec()
        };
        let infe_version = if self.widths.ids { 3 } else { 2 };
        for item in &self.items {
            let infe = [&self.id(item.id)[..], &[0, 0], &item.kind, b"\0"].concat();
            iinf.extend(full(*b"infe", infe_version, 0, &infe));
        }
        full(*b"iinf", u8::from(self.widths.iinf_count), 0, &iinf)
    }

    fn ipma(&self) -> Vec<u8> {
        let mut ipma = u32::try_from(self.items.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        for item in &self.items {
            ipma.extend(self.id(item.id));
            ipma.push(u8::try_from(item.properties.len()).unwrap());
            for &index in &item.properties {
                if self.widths.indices {
                    ipma.extend_from_slice(&(0x8000 | index).to_be_bytes());
                } else {
                    ipma.push(u8::try_from(index).unwrap());
                }
            }
        }
        let flags = u32::from(self.widths.indices);
        full(*b"ipma", u8::from(self.widths.ids), flags, &ipma)
    }
}

/// A box: 32-bit size, type, body.
pub(crate) fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let size = u32::try_from(body.len() + 8).unwrap();
    [&size.to_be_bytes()[..], &kind, body].concat()
}

/// A box with a 64-bit size (`size` 1, then `largesize`).
pub(crate) fn large(kind: [u8; 4], largesize: u64, body: &[u8]) -> Vec<u8> {
    [
        &1u32.to_be_bytes()[..],
        &kind,
        &largesize.to_be_bytes(),
        body,
    ]
    .concat()
}

/// A full box: a box whose body starts with a version and 24 flag bits.
pub(crate) fn full(kind: [u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut head = flags.to_be_bytes();
    head[0] = version;
    boxed(kind, &[&head[..], body].concat())
}

/// An image spatial extent property.
pub(crate) fn ispe(width: u32, height: u32) -> Vec<u8> {
    full(
        *b"ispe",
        0,
        0,
        &[width.to_be_bytes(), height.to_be_bytes()].concat(),
    )
}

/// An image rotation property: `quarter_turns` anticlockwise.
pub(crate) fn irot(quarter_turns: u8) -> Vec<u8> {
    boxed(*b"irot", &[quarter_turns])
}

/// An image mirror property.
pub(crate) fn imir(axis: u8) -> Vec<u8> {
    boxed(*b"imir", &[axis])
}
