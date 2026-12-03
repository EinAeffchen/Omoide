import os

from cv2.typing import MatLike
from sqlmodel import Session

from app.config import settings
from app.database import safe_commit
from app.logger import logger
from app.models import Media, Scene
from app.processors.base import MediaProcessor
from app.tagging import sanitize_custom_tag_list
from app.tagging_service import TagDetector, apply_tag_predictions
from app.frames import PhotoScene


class AutoTagger(MediaProcessor):
    name = "auto_tagger"
    order = 30
    default_tags = [
        "home", "work / office", "school / university", "outdoors", "indoors",
        "city / urban", "nature", "beach / coast", "mountains", "forest / woods",
        "park", "restaurant / cafe / bar", "museum / gallery", "airport / station",
        "travel / trip", "road trip", "birthday", "party", "wedding", "anniversary",
        "graduation", "halloween", "vacation", "concert / live music", "festival",
        "sports event", "conference", "person", "man", "woman", "couple", "group photo",
        "kids / children", "baby", "pet", "dog", "cat", "eating / dining",
        "cooking / baking", "bbq", "sports", "hiking / walking", "running", "cycling",
        "skiing / snowboarding", "swimming", "shopping", "music / playing instrument",
        "art / crafting", "gardening", "food / drink", "architecture / buildings",
        "car / vehicle", "flowers / plants", "art / design", "fashion / outfit",
        "technology / gadgets", "spring", "summer", "autumn / fall", "winter",
        "morning", "afternoon", "evening / night", "sunrise / sunset", "funny / humorous",
        "candid", "posed", "sentimental / nostalgic", "relaxing / calm", "action / dynamic",
        "landscape", "portrait", "black and white", "close-up / macro", "panorama",
        "blurry / abstract", "scenic",
    ]

    def load_model(self):
        self._detector = None
        self.active = settings.tagging.auto_tagging
        if not self.active:
            return
        tags = list(self.default_tags) if settings.tagging.use_default_tags else []
        tags.extend(settings.tagging.custom_tags)
        tags.extend(os.environ.get("CUSTOM_TAGS", "").split(","))
        tags = sanitize_custom_tag_list(tags)
        if not tags:
            self.active = False
            return
        import app.database as db
        with Session(db.engine) as session:
            self._detector = TagDetector(tags, session)

    def unload(self):
        self._detector = None

    def process(
        self, media: Media, session: Session,
        scenes: list[tuple[Scene, MatLike]] | list[PhotoScene] | list[Scene],
    ) -> bool | None:
        if media.ran_auto_tagging:
            return True
        if not media.embeddings_created:
            if not settings.processors.image_embedding_processor_active:
                media.ran_auto_tagging = True
                session.add(media)
                safe_commit(session)
            return True
        detector = getattr(self, "_detector", None)
        if detector is not None:
            predictions = detector.predict(media, session, scenes)
            if not predictions:
                logger.warning("AutoTagger: missing tag features for media %s", media.id)
                media.embeddings_created = False
                session.add(media)
                safe_commit(session)
                return True
            apply_tag_predictions(session, media, predictions)
        media.ran_auto_tagging = True
        session.add(media)
        safe_commit(session)
        return True

    def get_results(self, media_id: int, session: Session):
        media = session.get(Media, media_id)
        return media.tags if media else []

    def get_pending_condition(self):
        return Media.ran_auto_tagging == False  # noqa: E712

    def reset_for_media(self, media: Media, session: Session) -> None:
        media.ran_auto_tagging = False
        session.add(media)
