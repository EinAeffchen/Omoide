from fastapi import APIRouter, Body, Depends, HTTPException, Query, status
from sqlalchemy import delete
from sqlalchemy.orm import selectinload
from sqlmodel import Session, select

from app.database import get_session, safe_commit
from app.models import Media, MediaTagFeedback, MediaTagLink, Person, PersonTagLink, Tag
from app.pagination import paginate
from app.schemas.tag import CursorPage, TagRead

router = APIRouter()


@router.get("/", response_model=CursorPage)
def list_tags(
    limit: int = 50,
    cursor: str | None = Query(
        None, description="Opaque cursor from the previous page's `next_cursor`"
    ),
    session: Session = Depends(get_session),
):
    results, next_cursor = paginate(
        session,
        select(Tag).options(selectinload(Tag.media)),
        [(Tag.id, False)],
        cursor=cursor,
        limit=limit,
    )
    return CursorPage(next_cursor=next_cursor, items=results)


def get_or_create_tag(name: str, session: Session) -> Tag:
    name = name.lower()
    tag = session.exec(select(Tag).where(Tag.name == name)).first()
    if not tag:
        tag = Tag(name=name)
        session.add(tag)
        safe_commit(session)
        session.refresh(tag)
    return tag


def attach_tag_to_media(
    media_id: int,
    tag_id: int,
    session: Session,
    score: float | None = None,
) -> None:
    # avoid dupes
    # ensure both exist
    if not session.get(Media, media_id):
        raise HTTPException(404, "Media not found")
    if session.exec(select(Tag.id).where(Tag.id == tag_id)).first() is None:
        raise HTTPException(404, "Tag not found")
    existing = session.exec(
        select(MediaTagLink).where(
            MediaTagLink.tag_id == tag_id, MediaTagLink.media_id == media_id
        )
    ).first()
    from app.tagging_service import record_tag_feedback
    if score is None:
        record_tag_feedback(session, media_id, tag_id, accepted=True)
        if existing is not None:
            existing.auto_score, existing.auto_source = None, None
            session.add(existing)
            safe_commit(session)
            return
    elif (feedback := session.get(MediaTagFeedback, (media_id, tag_id))) is not None and not feedback.accepted:
        return
    if existing is not None:
        return
    link = MediaTagLink(media_id=media_id, tag_id=tag_id, auto_score=score)
    session.add(link)
    session.flush()
    from app.xmp import sync_sidecar
    media = session.get(Media, media_id)
    session.expire(media, ["tags"])
    sync_sidecar(session, media)
    safe_commit(session)


@router.post("/", response_model=Tag, status_code=status.HTTP_201_CREATED)
def create_tag(
    *,
    name: str = Body(..., embed=True),
    session: Session = Depends(get_session),
):
    tag = get_or_create_tag(name, session)
    return tag


@router.get("/{tag_id}", response_model=TagRead)
def get_tag(tag_id: int, session: Session = Depends(get_session)):
    tag = session.get(Tag, tag_id)
    if not tag:
        raise HTTPException(status_code=404, detail="Tag not found")
    # relationships media & persons auto‑loaded
    return tag


# Assign / remove on Media
@router.post("/media/{media_id}/{tag_id}", status_code=status.HTTP_204_NO_CONTENT)
def add_tag_to_media(
    media_id: int, tag_id: int, session: Session = Depends(get_session)
):
    attach_tag_to_media(media_id, tag_id, session)


@router.delete("/media/{media_id}/{tag_id}", status_code=status.HTTP_204_NO_CONTENT)
def remove_tag_from_media(
    media_id: int, tag_id: int, session: Session = Depends(get_session)
):
    if not session.get(Media, media_id) or session.exec(select(Tag.id).where(Tag.id == tag_id)).first() is None:
        raise HTTPException(404, "Media or tag not found")
    from app.tagging_service import record_tag_feedback
    record_tag_feedback(session, media_id, tag_id, accepted=False)
    session.exec(
        delete(MediaTagLink).where(
            MediaTagLink.media_id == media_id, MediaTagLink.tag_id == tag_id
        )
    )
    from app.xmp import sync_sidecar
    media = session.get(Media, media_id)
    if media:
        session.expire(media, ["tags"])
        sync_sidecar(session, media)
    safe_commit(session)


@router.delete("/{tag_id}", status_code=status.HTTP_204_NO_CONTENT)
def remove_tag(tag_id: int, session: Session = Depends(get_session)):
    affected = session.exec(select(MediaTagLink.media_id).where(MediaTagLink.tag_id == tag_id)).all()
    session.exec(delete(MediaTagLink).where(MediaTagLink.tag_id == tag_id))
    session.exec(delete(MediaTagFeedback).where(MediaTagFeedback.tag_id == tag_id))
    session.exec(delete(PersonTagLink).where(PersonTagLink.tag_id == tag_id))
    session.exec(delete(Tag).where(Tag.id == tag_id))
    from app.xmp import sync_sidecar
    for media_id in affected:
        media = session.get(Media, media_id)
        if media:
            session.expire(media, ["tags"])
            sync_sidecar(session, media)
    safe_commit(session)


# Assign / remove on Person
@router.post("/person/{person_id}/{tag_id}", status_code=status.HTTP_204_NO_CONTENT)
def add_tag_to_person(
    person_id: int, tag_id: int, session: Session = Depends(get_session)
):
    if not session.get(Person, person_id):
        raise HTTPException(404, "Person not found")
    if not session.get(Tag, tag_id):
        raise HTTPException(404, "Tag not found")
    link = PersonTagLink(person_id=person_id, tag_id=tag_id)
    session.add(link)
    safe_commit(session)


@router.delete("/person/{person_id}/{tag_id}", status_code=status.HTTP_204_NO_CONTENT)
def remove_tag_from_person(
    person_id: int, tag_id: int, session: Session = Depends(get_session)
):
    session.exec(
        delete(PersonTagLink).where(
            PersonTagLink.person_id == person_id,
            PersonTagLink.tag_id == tag_id,
        )
    )
    safe_commit(session)
