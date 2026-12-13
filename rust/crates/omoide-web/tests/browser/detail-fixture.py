"""P5-6 synthetic data. Fixed disposable profile only; never imports app."""
from pathlib import Path
from datetime import datetime,timedelta
import base64
import json
import re
import shutil
import sqlite3
import struct
import subprocess
import sys

repo = Path(__file__).resolve().parents[5]
root = repo / 'out/web-smoke/p5-6/appdata/omoide'
db = root / 'database/omoide.db'
assert db.is_file() and db.resolve().is_relative_to((repo/'out/web-smoke/p5-6').resolve())
mode = sys.argv[1]
def fixture_svg(mid):
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="600" height="450"><rect width="600" height="450" fill="hsl({mid*47%360},40%,35%)"/><circle cx="450" cy="95" r="55" fill="#ffd27a"/><path d="M0 450V300L180 120L400 450M180 450L410 180L600 360V450" fill="hsl({mid*47%360},40%,60%)"/><text x="30" y="410" fill="white" font-size="28">Detail fixture {mid}</text></svg>'
if mode == 'seed':
    with sqlite3.connect(db) as con:
        assert con.execute('SELECT count(*) FROM media').fetchone()[0] == 0, 'Seed only an empty isolated library'
    ffmpeg = shutil.which('ffmpeg')
    assert ffmpeg, 'ffmpeg must be on PATH to generate the disposable video fixtures'
    files = root/'fixture-media'
    files.mkdir(exist_ok=True)
    mp4 = files/'Clip & #2.mp4'
    subprocess.run([ffmpeg,'-v','error','-f','lavfi','-i','testsrc=size=320x240:rate=12','-f','lavfi','-i','sine=frequency=440:sample_rate=44100','-t','4','-c:v','libx264','-pix_fmt','yuv420p','-c:a','aac','-y',str(mp4)],check=True)
    avi = files/'Unplayable #5.avi'
    subprocess.run([ffmpeg,'-v','error','-i',str(mp4),'-c:v','ffv1','-c:a','pcm_s16le','-y',str(avi)],check=True)
    with sqlite3.connect(db) as con:
        assert con.execute('SELECT count(*) FROM media').fetchone()[0] == 0, 'Seed only an empty isolated library'
        now = datetime.now().isoformat(sep=' ',timespec='microseconds')
        for mid in range(1,31):
            stamp=(datetime.now()-timedelta(seconds=mid)).isoformat(sep=' ',timespec='microseconds')
            filename = '旅行 & #100%.svg' if mid==1 else mp4.name if mid==2 else 'Animated & #3.gif' if mid==3 else avi.name if mid==5 else f'Photo {mid:02}.svg'
            path = files/filename
            svg = fixture_svg(mid)
            if mid==3: path.write_bytes(base64.b64decode('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'))
            elif mid not in (2,5): path.write_text(svg,encoding='utf-8')
            thumb=f'0/旅行 & {mid}.svg'
            destination=root/'.omoide/thumbnails'/thumb
            destination.parent.mkdir(parents=True,exist_ok=True)
            destination.write_text(svg,encoding='utf-8')
            con.execute('''INSERT INTO media(id,path,filename,thumbnail_path,size,duration,width,height,views,inserted_at,created_at,faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,is_favorite,derived_from_id) VALUES(?,?,?,?,?,?,600,450,0,?,?,1,1,1,1,0,?)''',(mid,str(path),filename,thumb,path.stat().st_size,4.0 if mid in (2,3,5) else None,stamp,stamp,1 if mid==4 else None))
            con.execute('INSERT INTO exifdata(media_id,make,model,timestamp,iso,exposure_time,aperture,focal_length,lat,lon,city,country) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)',(mid,'Canon','EOS & R',now,200,'1/125','F4',50.0,35.68,139.76,'Tokyo','Japan'))
        for pid,name in [(1,'Aki <img src=x onerror="window.injected=true">'),(2,'Ren & Mei')]:
            con.execute('INSERT INTO person(id,name,views,is_favorite,appearance_count) VALUES(?,?,0,0,1)',(pid,name))
        for fid,mid,pid,t in [(1,1,1,None),(2,1,None,None),(3,1,None,None),(4,1,None,None),(5,2,1,0.5),(6,2,None,2.5),(7,4,2,None)]:
            con.execute('INSERT INTO face(id,media_id,person_id,thumbnail_path,bbox,timestamp) VALUES(?,?,?,?,?,?)',(fid,mid,pid,f'0/旅行 & {mid}.svg','[0,0,100,100]',t))
        con.execute('UPDATE person SET profile_face_id=CASE id WHEN 1 THEN 1 ELSE 7 END')
        for tid,name in [(1,'sea & sky'),(2,'旅行'),(3,'existing tag')]: con.execute('INSERT INTO tag(id,name) VALUES(?,?)',(tid,name))
        con.execute('INSERT INTO mediataglink(media_id,tag_id) VALUES(1,1)')
        for sid,start,end in [(1,0.0,2.0),(2,2.0,4.0)]: con.execute('INSERT INTO scene(id,media_id,start_time,end_time,thumbnail_path,description) VALUES(?,2,?,?,?,?)',(sid,start,end,'0/旅行 & 2.svg',f'Scene {sid}'))
    # sqlite-vec is needed only to seed deterministic similarity, without a model.
    import sqlite_vec
    with sqlite3.connect(db) as con:
        con.enable_load_extension(True)
        sqlite_vec.load(con)
        con.enable_load_extension(False)
        schema=con.execute("SELECT sql FROM sqlite_master WHERE name='media_embeddings'").fetchone()[0]
        dimension=int(re.search(r"float\[(\d+)\]",schema).group(1))
        for mid in (1,4,8):
            vector=[0.0]*dimension
            vector[0]=1.0
            if mid!=1: vector[1]=mid/100.0
            norm=sum(v*v for v in vector)**0.5
            con.execute('INSERT INTO media_embeddings(media_id,embedding) VALUES(?,?)',(mid,struct.pack(f'<{dimension}f',*(v/norm for v in vector))))
    (repo/'out/web-smoke/p5-6/fixture.json').write_text(json.dumps({'files':str(files),'image':str(files/'旅行 & #100%.svg')}),encoding='utf-8')
    with sqlite3.connect(db) as con:
        con.row_factory=sqlite3.Row
        tables=['media','exifdata','face','person','scene','tag','mediataglink','personmedialink']
        snapshot={table:[dict(row) for row in con.execute('SELECT * FROM '+table)] for table in tables}
    (repo/'out/web-smoke/p5-6/snapshot.json').write_text(json.dumps(snapshot),encoding='utf-8')
elif mode=='reset':
    snapshot=json.loads((repo/'out/web-smoke/p5-6/snapshot.json').read_text(encoding='utf-8'))
    with sqlite3.connect(db) as con:
        for table in ['mediataglink','personmedialink','face','person','scene','tag','exifdata','media']:
            con.execute('DELETE FROM '+table)
        for table,rows in snapshot.items():
            for row in rows:
                columns=list(row)
                con.execute('INSERT INTO '+table+'('+','.join(columns)+') VALUES('+','.join('?' for _ in columns)+')',[row[c] for c in columns])
        con.execute('DELETE FROM processingtask')
    # Faces reuse their media's thumbnail file, and deleting a face removes
    # its thumbnail, so every fixture thumbnail is restored.
    for mid in range(1,31):
        (root/'.omoide/thumbnails'/f'0/旅行 & {mid}.svg').write_text(fixture_svg(mid),encoding='utf-8')
    for mid in (29,30):
        (root/'fixture-media'/f'Photo {mid:02}.svg').write_text(fixture_svg(mid),encoding='utf-8')
elif mode in ('complete-conversion','fail-conversion'):
    task_id=sys.argv[2]
    with sqlite3.connect(db) as con:
        con.execute('UPDATE processingtask SET status=?,processed=100,finished_at=? WHERE id=?',('completed' if mode=='complete-conversion' else 'failed',datetime.now().isoformat(sep=' ',timespec='microseconds'),task_id))
else:
    raise ValueError(mode)
print(mode)
