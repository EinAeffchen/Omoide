"""Synthetic P5-7 profile only. No app import, no CLIP weights required."""
from pathlib import Path
from datetime import datetime,timedelta
import json
import shutil
import sqlite3
import subprocess
import sys

repo=Path(__file__).resolve().parents[5]
root=repo/'out/web-smoke/p5-7/appdata/omoide'
db=root/'database/omoide.db'
assert db.is_file() and db.resolve().is_relative_to((repo/'out/web-smoke/p5-7').resolve())
mode=sys.argv[1]
tables=['tag','mediataglink','persontaglink']
if mode=='seed':
    with sqlite3.connect(db) as con:
        assert con.execute('SELECT count(*) FROM media').fetchone()[0]==0,'Seed only an empty isolated library'
    files=root/'fixture-media'
    files.mkdir(exist_ok=True)
    clip=files/'sample.mp4'
    ffmpeg=shutil.which('ffmpeg')
    assert ffmpeg,'ffmpeg must be on PATH'
    subprocess.run([ffmpeg,'-v','error','-f','lavfi','-i','testsrc=size=320x240:rate=12','-t','2','-pix_fmt','yuv420p','-y',str(clip)],check=True)
    with sqlite3.connect(db) as con:
        for mid in range(1,81):
            video=mid==2 or mid%5==0
            name='旅行 & #100%.svg' if mid==1 else f'Search fixture {mid:02}.'+('mp4' if video else 'svg')
            path=files/name
            svg=f'<svg xmlns="http://www.w3.org/2000/svg" width="600" height="450"><rect width="600" height="450" fill="hsl({mid*37%360},40%,35%)"/><circle cx="450" cy="90" r="55" fill="#ffd27a"/><path d="M0 450V310L180 120L410 450M200 450L410 220L600 370V450" fill="hsl({mid*37%360},40%,60%)"/><text x="30" y="410" fill="white" font-size="28">Search fixture {mid}</text></svg>'
            if video:shutil.copyfile(clip,path)
            else:path.write_text(svg,encoding='utf-8')
            thumb=f'0/旅行 & {mid}.svg'
            dest=root/'.omoide/thumbnails'/thumb
            dest.parent.mkdir(parents=True,exist_ok=True)
            dest.write_text(svg,encoding='utf-8')
            stamp=(datetime.now()-timedelta(seconds=mid)).isoformat(sep=' ',timespec='microseconds')
            con.execute('INSERT INTO media(id,path,filename,thumbnail_path,size,duration,width,height,views,inserted_at,created_at,faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,is_favorite) VALUES(?,?,?,?,?,?,600,450,0,?,?,1,1,1,1,0)',(mid,str(path),name,thumb,path.stat().st_size,2.0 if video else None,stamp,stamp))
        for pid in range(1,66):
            name='Aki & 旅行' if pid==1 else f'Search Person {pid:02}'
            if pid==3:name='Search Person <img src=x onerror="window.injected=true">'
            con.execute('INSERT INTO person(id,name,views,is_favorite,appearance_count,profile_face_id) VALUES(?,?,0,0,?,?)',(pid,name,100-pid,pid))
            con.execute('INSERT INTO face(id,media_id,person_id,thumbnail_path,bbox) VALUES(?,?,?,?,?)',(pid,pid,pid,f'0/旅行 & {pid}.svg','[0,0,100,100]'))
        for mid in range(2,12):con.execute('INSERT INTO personmedialink(person_id,media_id,created_at) VALUES(1,?,?)',(mid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
        for tid in range(1,66):
            con.execute('INSERT INTO tag(id,name) VALUES(?,?)',(tid,'search 旅行 & sea' if tid==1 else f'search tag {tid:02}'))
        con.execute('INSERT INTO mediataglink(media_id,tag_id) VALUES(1,1)')
        con.execute('INSERT INTO persontaglink(person_id,tag_id) VALUES(1,1)')
        for sid,start,end in [(1,0.5,1.0),(2,1.0,2.0)]:con.execute('INSERT INTO scene(id,media_id,start_time,end_time,thumbnail_path,description) VALUES(?,2,?,?,?,?)',(sid,start,end,'0/旅行 & 2.svg' if sid==2 else None,f'Search scene {sid}'))
        con.row_factory=sqlite3.Row
        snapshot={table:[dict(r) for r in con.execute('SELECT * FROM '+table)] for table in tables}
    (repo/'out/web-smoke/p5-7/snapshot.json').write_text(json.dumps(snapshot),encoding='utf-8')
    upload=files/'query 旅行.png'
    shutil.copyfile(repo/'rust/crates/omoide-web/assets/omoide_header_light.png',upload)
    (repo/'out/web-smoke/p5-7/fixture.json').write_text(json.dumps({'upload':str(upload)}),encoding='utf-8')
elif mode=='reset':
    snapshot=json.loads((repo/'out/web-smoke/p5-7/snapshot.json').read_text(encoding='utf-8'))
    with sqlite3.connect(db) as con:
        for table in tables[::-1]:con.execute('DELETE FROM '+table)
        for table,rows in snapshot.items():
            for row in rows:con.execute('INSERT INTO '+table+'('+','.join(row)+') VALUES('+','.join('?' for _ in row)+')',list(row.values()))
        con.execute('UPDATE person SET is_favorite=0')
        con.execute('UPDATE media SET is_favorite=0')
        con.execute('DELETE FROM processingtask')
elif mode=='complete-processing':
    stamp=datetime.now().isoformat(sep=' ',timespec='microseconds')
    with sqlite3.connect(db) as con:con.execute('INSERT OR REPLACE INTO processingtask(id,task_type,status,total,processed,created_at,finished_at) VALUES(?,?,?,1,1,?,?)',('search-fast-processor','run_processor_for_media','completed',stamp,stamp))
else:raise ValueError(mode)
print(mode)
