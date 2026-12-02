//! REQ-PAP-300 / DET-PAP-296: top distinct documents, never top passages.
use super::QueryBudget;
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
};
use tantivy::{
    collector::{Collector, SegmentCollector},
    columnar::StrColumn,
    DocAddress, DocId, Score, SegmentOrdinal, SegmentReader,
};

#[derive(Clone, Copy, Debug)]
struct Rank {
    score: f32,
    group: u64,
    doc: DocId,
}
impl PartialEq for Rank {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Rank {}
impl PartialOrd for Rank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Rank {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .total_cmp(&other.score)
            .then(other.group.cmp(&self.group))
            .then(other.doc.cmp(&self.doc))
    }
}
#[derive(Debug)]
pub(super) struct Hit {
    pub score: f32,
    pub order: String,
    pub address: DocAddress,
}
pub(super) struct GroupedTop {
    pub limit: usize,
    pub budget: QueryBudget,
}
pub(super) struct GroupedSegment {
    limit: usize,
    order: StrColumn,
    segment: SegmentOrdinal,
    groups: HashMap<u64, Rank>,
    ranks: BTreeSet<Rank>,
    budget: QueryBudget,
    visited: usize,
    failure: Option<String>,
}
impl Collector for GroupedTop {
    type Fruit = Vec<Hit>;
    type Child = GroupedSegment;
    fn requires_scoring(&self) -> bool {
        true
    }
    fn for_segment(
        &self,
        segment: SegmentOrdinal,
        reader: &SegmentReader,
    ) -> tantivy::Result<Self::Child> {
        Ok(GroupedSegment {
            limit: self.limit,
            order: reader.fast_fields().str("document_order")?.ok_or_else(|| {
                tantivy::TantivyError::InvalidArgument("missing document order".into())
            })?,
            segment,
            groups: HashMap::new(),
            ranks: BTreeSet::new(),
            budget: self.budget.clone(),
            visited: 0,
            failure: None,
        })
    }
    fn merge_fruits(
        &self,
        fruits: Vec<<Self::Child as SegmentCollector>::Fruit>,
    ) -> tantivy::Result<Self::Fruit> {
        let mut groups: HashMap<String, Hit> = HashMap::new();
        for fruit in fruits {
            for hit in fruit.map_err(tantivy::TantivyError::InvalidArgument)? {
                let id = hit
                    .order
                    .split_once("gg")
                    .ok_or_else(|| {
                        tantivy::TantivyError::InvalidArgument("invalid document order".into())
                    })?
                    .1
                    .to_owned();
                match groups.entry(id) {
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(hit);
                    }
                    std::collections::hash_map::Entry::Occupied(mut e) => {
                        if compare(&hit, e.get()) == Ordering::Less {
                            e.insert(hit);
                        }
                    }
                }
            }
        }
        let mut hits: Vec<_> = groups.into_values().collect();
        hits.sort_by(compare);
        hits.truncate(self.limit);
        Ok(hits)
    }
}
fn compare(a: &Hit, b: &Hit) -> Ordering {
    b.score
        .total_cmp(&a.score)
        .then(a.order.cmp(&b.order))
        .then(a.address.cmp(&b.address))
}
impl SegmentCollector for GroupedSegment {
    type Fruit = Result<Vec<Hit>, String>;
    fn collect(&mut self, doc: DocId, score: Score) {
        if self.failure.is_some() {
            return;
        }
        self.visited += 1;
        if self.visited % 256 == 1 {
            if let Err(error) = self.budget.check() {
                self.failure = Some(error);
                return;
            }
        }
        let Some(group) = self.order.term_ords(doc).next() else {
            self.failure = Some("missing document order value".into());
            return;
        };
        let rank = Rank { score, group, doc };
        if let Some(old) = self.groups.get(&group).copied() {
            if rank <= old {
                return;
            }
            self.ranks.remove(&old);
        } else if self.groups.len() >= self.limit {
            let worst = *self.ranks.first().expect("nonempty collector");
            if rank <= worst {
                return;
            }
            self.ranks.remove(&worst);
            self.groups.remove(&worst.group);
        }
        self.groups.insert(group, rank);
        self.ranks.insert(rank);
    }
    fn harvest(self) -> Self::Fruit {
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.budget.check()?;
        self.ranks
            .into_iter()
            .map(|rank| {
                let mut order = String::new();
                if !self
                    .order
                    .ord_to_str(rank.group, &mut order)
                    .map_err(|e| e.to_string())?
                {
                    return Err("missing ordered document term".into());
                }
                Ok(Hit {
                    score: rank.score,
                    order,
                    address: DocAddress::new(self.segment, rank.doc),
                })
            })
            .collect()
    }
}
