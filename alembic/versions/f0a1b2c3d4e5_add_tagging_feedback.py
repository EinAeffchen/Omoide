"""Remember tag feedback and cache tag-only image features."""
from alembic import op
import sqlalchemy as sa

revision = "f0a1b2c3d4e5"
down_revision = "e8f9a0b1c2d3"
branch_labels = None
depends_on = None


def upgrade():
    op.add_column("mediataglink", sa.Column("auto_source", sa.String(), nullable=True))
    op.create_table("mediatagfeedback",
        sa.Column("media_id", sa.Integer(), sa.ForeignKey("media.id"), primary_key=True),
        sa.Column("tag_id", sa.Integer(), sa.ForeignKey("tag.id"), primary_key=True),
        sa.Column("accepted", sa.Boolean(), nullable=False),
        sa.Column("updated_at", sa.DateTime(), nullable=False))
    op.create_index("ix_mediatagfeedback_tag_id", "mediatagfeedback", ["tag_id"])
    op.execute(sa.text("""
        INSERT INTO mediatagfeedback (media_id,tag_id,accepted,updated_at)
        SELECT media_id,tag_id,1,CURRENT_TIMESTAMP FROM mediataglink WHERE auto_score IS NULL
    """))
    op.create_table("taggingfeature",
        sa.Column("media_id", sa.Integer(), sa.ForeignKey("media.id"), primary_key=True),
        sa.Column("recipe", sa.String(), nullable=False),
        sa.Column("source_mtime_ns", sa.BigInteger(), nullable=False),
        sa.Column("source_size", sa.BigInteger(), nullable=False),
        sa.Column("dimension", sa.Integer(), nullable=False),
        sa.Column("vectors", sa.LargeBinary(), nullable=False),
        sa.Column("ram_model", sa.String(), nullable=True),
        sa.Column("ram_scores", sa.JSON(), nullable=True))


def downgrade():
    op.drop_table("taggingfeature")
    op.drop_table("mediatagfeedback")
    op.drop_column("mediataglink", "auto_source")
