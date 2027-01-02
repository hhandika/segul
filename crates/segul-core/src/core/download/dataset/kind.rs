//! Types of files that SEGUL reads, told apart by their names.

/// Type of a published file. A name can fit several types, such as NEXUS
/// files, which hold alignments or trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileKind {
    /// Alignments and other sequences.
    Sequence,
    Tree,
    Reads,
    Contigs,
    /// Multi-genome alignments.
    Maf,
    Bed,
    Partition,
    Archive,
}

const FASTA: [&str; 5] = ["fasta", "fa", "fas", "fsa", "fna"];
const NEXUS: [&str; 3] = ["nexus", "nex", "nxs"];
const PHYLIP: [&str; 3] = ["phylip", "phy", "ph"];
// Without `xml` and `net`, which mostly hold other data.
const TREE: [&str; 21] = [
    "nwk",
    "newick",
    "nh",
    "tre",
    "tree",
    "trees",
    "treefile",
    "contree",
    "ufboot",
    "boottrees",
    "parstree",
    "bionj",
    "mltrees",
    "runtrees",
    "suptree",
    "treels",
    "treefiles",
    "nhx",
    "enwk",
    "enewick",
    "phyloxml",
];
const TREE_XML: [&str; 2] = ["pxml", "nexml"];
/// Words in the names of partition files that end in `.txt`.
const PARTITION_WORDS: [&str; 3] = ["partition", "charset", "scheme"];

impl FileKind {
    pub const ALL: [Self; 8] = [
        Self::Sequence,
        Self::Tree,
        Self::Reads,
        Self::Contigs,
        Self::Maf,
        Self::Bed,
        Self::Partition,
        Self::Archive,
    ];

    /// Name in commands and reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sequence => "sequence",
            Self::Tree => "tree",
            Self::Reads => "reads",
            Self::Contigs => "contigs",
            Self::Maf => "maf",
            Self::Bed => "bed",
            Self::Partition => "partition",
            Self::Archive => "archive",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Types that the file `name` fits. Empty for files SEGUL does not read.
    pub fn of(name: &str) -> Vec<Self> {
        let name = name.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .filter(|kind| kind.fits(&name))
            .collect()
    }

    /// Types of the file `name`, if it fits one of `kinds`, or any type when
    /// these are empty.
    pub(super) fn wanted(name: &str, kinds: &[Self]) -> Option<Vec<Self>> {
        let found = Self::of(name);
        let is_wanted = !found.is_empty()
            && (kinds.is_empty() || found.iter().any(|kind| kinds.contains(kind)));
        is_wanted.then_some(found)
    }

    /// Extensions without a dot, and without the gzip ending.
    pub fn extensions(self) -> Vec<&'static str> {
        match self {
            Self::Sequence => [&FASTA[..], &NEXUS, &PHYLIP].concat(),
            Self::Tree => [&TREE[..], &TREE_XML, &NEXUS].concat(),
            Self::Reads => vec!["fastq", "fq"],
            Self::Contigs => FASTA.to_vec(),
            Self::Maf => vec!["maf"],
            Self::Bed => vec!["bed"],
            Self::Partition => [&["partition", "part"][..], &NEXUS].concat(),
            Self::Archive => vec!["zip", "tgz"],
        }
    }

    /// Whether gzipped files of this type are read.
    pub fn reads_gzip(self) -> bool {
        matches!(
            self,
            Self::Tree | Self::Reads | Self::Contigs | Self::Maf | Self::Bed
        )
    }

    // `name` is in lowercase.
    fn fits(self, name: &str) -> bool {
        if name.ends_with(".tar.gz") {
            return self == Self::Archive;
        }
        let inner = match name.strip_suffix(".gz") {
            Some(_) if !self.reads_gzip() => return false,
            Some(inner) => inner,
            None => name,
        };
        let Some((stem, extension)) = inner.rsplit_once('.') else {
            return false;
        };
        let is_partition_text = self == Self::Partition
            && extension == "txt"
            && PARTITION_WORDS.iter().any(|word| stem.contains(word));
        is_partition_text || self.extensions().contains(&extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kinds_of_names() {
        use FileKind::*;

        for (name, kinds) in [
            ("loci.nex", vec![Sequence, Tree, Partition]),
            ("genes.PHY", vec![Sequence]),
            ("genome.fna.gz", vec![Contigs]),
            ("genome.fa", vec![Sequence, Contigs]),
            ("run_1.fq.gz", vec![Reads]),
            ("chr1.maf.gz", vec![Maf]),
            ("exons.bed", vec![Bed]),
            ("all.trees.gz", vec![Tree]),
            ("mm39.35way.nh", vec![Tree]),
            ("best_scheme.txt", vec![Partition]),
            ("data.tar.gz", vec![Archive]),
            ("data.zip", vec![Archive]),
            ("genes.phy.gz", vec![]),
            ("README.txt", vec![]),
            ("figure.pdf", vec![]),
            ("script.tar", vec![]),
            ("tree", vec![]),
        ] {
            assert_eq!(FileKind::of(name), kinds, "{name}");
        }
    }

    #[test]
    fn test_names_round_trip() {
        for kind in FileKind::ALL {
            assert_eq!(FileKind::from_name(kind.name()), Some(kind));
        }
    }
}
