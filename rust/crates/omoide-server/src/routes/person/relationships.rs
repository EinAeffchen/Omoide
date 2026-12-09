//! `app/api/person/relationships.py`: the co-appearance graph around a
//! person.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, RawQuery, State};
use serde::Serialize;
use sqlx::SqliteConnection;

use super::person_not_found;
use crate::error::ApiResult;
use crate::models::{PersonRow, person_row};
use crate::params::{Checks, QueryMap};
use crate::state::AppState;

/// `RelationshipNode`.
#[derive(Debug, Clone, Serialize)]
pub struct RelationshipNode {
    pub id: i64,
    pub name: Option<String>,
    pub profile_thumbnail: Option<String>,
    pub depth: i64,
}

/// `RelationshipEdge`.
#[derive(Debug, Clone, Serialize)]
pub struct RelationshipEdge {
    pub source: i64,
    pub target: i64,
    pub weight: i64,
}

/// `RelationshipGraph`.
#[derive(Debug, Serialize)]
pub struct RelationshipGraph {
    pub nodes: Vec<RelationshipNode>,
    pub edges: Vec<RelationshipEdge>,
    pub root_id: i64,
    pub max_depth: i64,
}

/// The graph under construction (the route's closures in Python).
struct Graph {
    nodes: HashMap<i64, RelationshipNode>,
    /// Python's session identity map: a person is loaded once.
    persons: HashMap<i64, PersonRow>,
}

impl Graph {
    async fn load_person(
        &mut self,
        c: &mut SqliteConnection,
        pid: i64,
    ) -> sqlx::Result<Option<PersonRow>> {
        if let Some(p) = self.persons.get(&pid) {
            return Ok(Some(p.clone()));
        }
        let person = person_row(c, pid).await?;
        if let Some(p) = &person {
            self.persons.insert(pid, p.clone());
        }
        Ok(person)
    }

    /// `_ensure_node`: adds the person (or lowers their depth); `false`
    /// when the person does not exist.
    async fn ensure_node(
        &mut self,
        c: &mut SqliteConnection,
        pid: i64,
        depth: i64,
    ) -> sqlx::Result<bool> {
        if let Some(node) = self.nodes.get_mut(&pid) {
            node.depth = node.depth.min(depth);
            return Ok(true);
        }
        let Some(person) = self.load_person(c, pid).await? else {
            return Ok(false);
        };
        let thumbnail = match person.profile_face_id {
            Some(face_id) => sqlx::query_scalar::<_, Option<String>>(
                "SELECT face.thumbnail_path FROM face WHERE face.id = ?",
            )
            .bind(face_id)
            .fetch_optional(&mut *c)
            .await?
            .flatten()
            .filter(|t| !t.is_empty()),
            None => None,
        };
        self.nodes.insert(
            pid,
            RelationshipNode {
                id: pid,
                name: person.name,
                profile_thumbnail: thumbnail,
                depth,
            },
        );
        Ok(true)
    }
}

/// `GET /api/person/{person_id}/relationships?depth=&max_nodes=`: a
/// breadth-first walk over co-appearances (strongest first) up to `depth`
/// generations and `max_nodes` persons (default
/// `general.person_relationship_max_nodes`).
pub async fn get_person_relationships(
    State(state): State<Arc<AppState>>,
    UrlPath(person_id): UrlPath<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<RelationshipGraph>> {
    let q = QueryMap::parse(query.as_deref());
    let mut checks = Checks::new();
    let person_id = checks.path_int("person_id", &person_id);
    let depth = checks.query_int_in(&q, "depth", 3, Some(1), Some(5));
    let max_nodes = if q.get("max_nodes").is_some() {
        checks.query_int_in(&q, "max_nodes", 0, Some(1), Some(500))
    } else {
        None
    };
    checks.finish()?;
    let (person_id, depth) = (person_id.unwrap_or_default(), depth.unwrap_or(3));
    let mut c = state.pool().acquire().await?;
    let mut graph = Graph {
        nodes: HashMap::new(),
        persons: HashMap::new(),
    };
    if graph.load_person(&mut c, person_id).await?.is_none() {
        return Err(person_not_found());
    }
    let max_nodes = max_nodes
        .unwrap_or(state.settings().general.person_relationship_max_nodes)
        .clamp(1, 500) as usize;

    // (a, b) sorted → weight, in first-seen order
    let mut edges: Vec<((i64, i64), i64)> = Vec::new();
    let mut visited: HashSet<i64> = HashSet::new();
    let mut queue: VecDeque<(i64, i64)> = VecDeque::from([(person_id, 0)]);
    while graph.nodes.len() < max_nodes {
        let Some((current, current_depth)) = queue.pop_front() else {
            break;
        };
        if !visited.insert(current) {
            continue;
        }
        if !graph.ensure_node(&mut c, current, current_depth).await? {
            continue;
        }
        if current_depth >= depth {
            continue;
        }
        let relationships: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
            "SELECT person_relationship.person_a_id, person_relationship.person_b_id, \
             person_relationship.coappearance_count FROM person_relationship \
             WHERE (person_relationship.person_a_id = ? OR person_relationship.person_b_id = ?) \
             AND person_relationship.coappearance_count > ? \
             ORDER BY person_relationship.coappearance_count DESC",
        )
        .bind(current)
        .bind(current)
        .bind(0)
        .fetch_all(&mut *c)
        .await?;
        for (a, b, count) in relationships {
            let neighbour = if a == current { b } else { a };
            let weight = count.unwrap_or(0);
            if weight <= 0 {
                continue;
            }
            if graph.nodes.len() >= max_nodes && !graph.nodes.contains_key(&neighbour) {
                continue;
            }
            if !graph
                .ensure_node(&mut c, neighbour, current_depth + 1)
                .await?
            {
                continue;
            }
            let key = (current.min(neighbour), current.max(neighbour));
            match edges.iter_mut().find(|(k, _)| *k == key) {
                Some((_, w)) => *w = (*w).max(weight),
                None => edges.push((key, weight)),
            }
            if !visited.contains(&neighbour) && current_depth < depth {
                queue.push_back((neighbour, current_depth + 1));
            }
        }
    }
    if !graph.nodes.contains_key(&person_id) {
        graph.ensure_node(&mut c, person_id, 0).await?;
    }
    let mut nodes: Vec<RelationshipNode> = graph.nodes.values().cloned().collect();
    nodes.sort_by_key(|n| (n.depth, n.id));
    let edges = edges
        .into_iter()
        .filter(|((a, b), _)| graph.nodes.contains_key(a) && graph.nodes.contains_key(b))
        .map(|((source, target), weight)| RelationshipEdge {
            source,
            target,
            weight,
        })
        .collect();
    Ok(Json(RelationshipGraph {
        nodes,
        edges,
        root_id: person_id,
        max_depth: depth,
    }))
}
