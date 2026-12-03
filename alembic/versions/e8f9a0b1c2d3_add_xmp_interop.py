"""Store XMP metadata and derivative links."""
from alembic import op
import sqlalchemy as sa

revision = "e8f9a0b1c2d3"
down_revision = "d6e7f8a9b0c1"
branch_labels = None
depends_on = None


def upgrade():
    columns = {c["name"] for c in sa.inspect(op.get_bind()).get_columns("media")}
    for column in (
        sa.Column("rating", sa.Integer()), sa.Column("label", sa.String()),
        sa.Column("title", sa.String()), sa.Column("description", sa.String()),
        sa.Column("xmp_state", sa.JSON()), sa.Column("derived_from_id", sa.Integer()),
    ):
        if column.name not in columns:
            op.add_column("media", column)
    indexes = {i["name"] for i in sa.inspect(op.get_bind()).get_indexes("media")}
    if "ix_media_derived_from_id" not in indexes:
        op.create_index("ix_media_derived_from_id", "media", ["derived_from_id"])


def downgrade():
    with op.batch_alter_table("media") as batch:
        batch.drop_index("ix_media_derived_from_id")
        for name in ("derived_from_id", "xmp_state", "description", "title", "label", "rating"):
            batch.drop_column(name)
