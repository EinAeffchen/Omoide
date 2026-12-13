"""Synthetic P5-10 profile only. No app import, no CLIP weights required."""
from pathlib import Path
from datetime import datetime,timedelta
import json
import shutil
import sqlite3
import subprocess
import sys
import math
import struct
import sqlite_vec

repo=Path(__file__).resolve().parents[5]
root=repo/'out/web-smoke/p5-10/appdata/omoide'
db=root/'database/omoide.db'
assert db.is_file() and db.resolve().is_relative_to((repo/'out/web-smoke/p5-10').resolve())
mode=sys.argv[1]
tables=['media','person','face','personmedialink','tag','mediataglink','persontaglink','timelineevent','person_relationship','album','albummedialink','event','eventmedialink','exifdata','duplicategroup','duplicatemedia','duplicateignore','blacklist']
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
        for mid in range(1,151):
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
        for mid in range(12,46):con.execute('INSERT OR IGNORE INTO personmedialink(person_id,media_id,created_at) VALUES(1,?,?)',(mid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
        for fid in range(100,146):con.execute('INSERT INTO face(id,media_id,person_id,thumbnail_path,bbox,timestamp) VALUES(?,?,?,?,?,?)',(fid,2,1 if fid<125 else None,'0/\u65c5\u884c & 2.svg','[0,0,100,100]',(fid-100)*0.02))
        for mid in range(2,8):con.execute('INSERT OR IGNORE INTO personmedialink(person_id,media_id,created_at) VALUES(2,?,?)',(mid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
        con.execute('INSERT INTO timelineevent(id,person_id,title,event_date,description,recurrence) VALUES(1,1,?,?,?,?)',('Fixture birthday',datetime.now().strftime('2020-%m-%d'),'Synthetic timeline event','yearly'))
        con.execute('INSERT OR REPLACE INTO person_relationship(person_a_id,person_b_id,coappearance_count) VALUES(1,2,6),(2,3,2)')
        con.execute("INSERT INTO album(id,name,created_at,cover_media_id) VALUES(1,'Fixture album',?,1)",(datetime.now().isoformat(sep=' ',timespec='microseconds'),))
        for mid in range(1,71):con.execute('INSERT INTO albummedialink(album_id,media_id,created_at) VALUES(1,?,?)',(mid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
        for eid in range(1,66):
            con.execute('INSERT INTO event(id,title,title_is_custom,start_at,end_at,media_count,cover_media_id) VALUES(?,?,1,?,?,3,1)',(eid,'Trip \u65c5\u884c' if eid==1 else f'Event {eid:02}','2024-01-02 12:00:00.000000','2024-01-04 12:00:00.000000'))
            for mid in range(1,4):con.execute('INSERT INTO eventmedialink(event_id,media_id) VALUES(?,?)',(eid,mid))
        for mid,lat,lon,city,country in [(1,35.68,139.76,'Tokyo & \u65c5\u884c','Japan'),(2,35.6801,139.7601,'Tokyo & \u65c5\u884c','Japan'),(3,40.0,-87.0,'',None)]:
            con.execute('INSERT INTO exifdata(media_id,lat,lon,city,country,location_set_manually,extracted) VALUES(?,?,?,?,?,0,1)',(mid,lat,lon,city,country))
        con.execute("UPDATE media SET created_at=CASE WHEN id%2=0 THEN '2023-06-04 12:00:00.000000' ELSE '2024-06-04 12:00:00.000000' END")
        con.execute('UPDATE media SET laplacian_score=id%150')
        con.execute("UPDATE media SET processing_error='Synthetic extraction error' WHERE id BETWEEN 31 AND 90")
        con.execute("UPDATE media SET missing_since=?,missing_confirmed=CASE WHEN id>140 THEN 1 ELSE 0 END WHERE id BETWEEN 91 AND 150",((datetime.now()-timedelta(days=5)).isoformat(sep=' ',timespec='microseconds'),))
        recovery=files/'Recoverable fixture.png'
        shutil.copyfile(repo/'rust/crates/omoide-web/assets/brand/logo-light.png',recovery)
        con.execute('UPDATE media SET path=?,filename=? WHERE id=31',(str(recovery),recovery.name))
        for gid in range(1,21):
            con.execute('INSERT INTO duplicategroup(id,created_at) VALUES(?,?)',(gid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
            for mid in range((gid-1)*3+1,gid*3+1):con.execute('INSERT INTO duplicatemedia(group_id,media_id) VALUES(?,?)',(gid,mid))
        con.row_factory=sqlite3.Row
        snapshot={table:[dict(r) for r in con.execute('SELECT * FROM '+table)] for table in tables}
    (repo/'out/web-smoke/p5-10/snapshot.json').write_text(json.dumps(snapshot),encoding='utf-8')
    upload=files/'query 旅行.png'
    shutil.copyfile(repo/'rust/crates/omoide-web/assets/brand/logo-light.png',upload)
    (repo/'out/web-smoke/p5-10/fixture.json').write_text(json.dumps({'upload':str(upload)}),encoding='utf-8')
elif mode=='reset':
    snapshot=json.loads((repo/'out/web-smoke/p5-10/snapshot.json').read_text(encoding='utf-8'))
    with sqlite3.connect(db) as con:
        for table in tables[::-1]:con.execute('DELETE FROM '+table)
        for table,rows in snapshot.items():
            for row in rows:con.execute('INSERT INTO '+table+'('+','.join(row)+') VALUES('+','.join('?' for _ in row)+')',list(row.values()))
        con.execute('UPDATE person SET is_favorite=0')
        con.execute('UPDATE media SET is_favorite=0')
        con.execute("UPDATE media SET created_at=CASE WHEN id%2=0 THEN '2023-06-04 12:00:00.000000' ELSE '2024-06-04 12:00:00.000000' END")
        con.execute('DELETE FROM processingtask')
        for row in snapshot['media']:
            original=Path(row['path'])
            assert original.resolve().is_relative_to((repo/'out/web-smoke/p5-10').resolve())
            if not original.exists():
                if original.suffix=='.mp4':shutil.copyfile(root/'fixture-media/sample.mp4',original)
                elif original.suffix=='.png':shutil.copyfile(repo/'rust/crates/omoide-web/assets/brand/logo-light.png',original)
                else:original.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><rect width="100" height="100" fill="steelblue"/></svg>',encoding='utf-8')
        for row in snapshot['media']:
            thumbnail=root/'.omoide/thumbnails'/row['thumbnail_path']
            assert thumbnail.resolve().is_relative_to((repo/'out/web-smoke/p5-10').resolve())
            if not thumbnail.exists():
                thumbnail.parent.mkdir(parents=True,exist_ok=True)
                thumbnail.write_text(f'<svg xmlns="http://www.w3.org/2000/svg" width="600" height="450"><rect width="600" height="450" fill="hsl({row["id"]*37%360},40%,35%)"/><circle cx="450" cy="90" r="55" fill="#ffd27a"/><path d="M0 450V310L180 120L410 450M200 450L410 220L600 370V450" fill="hsl({row["id"]*37%360},40%,60%)"/></svg>',encoding='utf-8')
    # Missing-media path prefixes match whole folders (F165), so media
    # 130-149 live in folders named after their ten.
    with sqlite3.connect(db) as con:
        for mid,old in con.execute('SELECT id,path FROM media WHERE id BETWEEN 130 AND 149').fetchall():
            old=Path(old);new=old.parent/f'Search fixture {mid//10}'/old.name
            assert new.resolve().is_relative_to((repo/'out/web-smoke/p5-10').resolve())
            new.parent.mkdir(exist_ok=True)
            if not new.exists():shutil.copyfile(old,new)
            con.execute('UPDATE media SET path=? WHERE id=?',(str(new),mid))
elif mode=='complete-organize':
    stamp=datetime.now().isoformat(sep=' ',timespec='microseconds')
    with sqlite3.connect(db) as con:con.execute("INSERT OR REPLACE INTO processingtask(id,task_type,status,total,processed,created_at,finished_at) VALUES('organize-fast','build_events','completed',1,1,?,?)",(stamp,stamp))
elif mode=='complete-export':
    with sqlite3.connect(db) as con:con.execute("UPDATE processingtask SET status='completed',processed=45,total=45,finished_at=? WHERE task_type='export_person_media'",(datetime.now().isoformat(sep=' ',timespec='microseconds'),))
elif mode=='complete-processing':
    stamp=datetime.now().isoformat(sep=' ',timespec='microseconds')
    with sqlite3.connect(db) as con:con.execute('INSERT OR REPLACE INTO processingtask(id,task_type,status,total,processed,created_at,finished_at) VALUES(?,?,?,1,1,?,?)',('search-fast-processor','run_processor_for_media','completed',stamp,stamp))
else:raise ValueError(mode)
if mode in ('seed','reset'):
    with sqlite3.connect(db) as con:
        con.enable_load_extension(True)
        sqlite_vec.load(con)
        con.execute('DELETE FROM person_embeddings')
        con.execute('DELETE FROM face_embeddings')
        for pid,angle in [(1,0.0),(2,0.2),(3,0.5)]:
            vector=struct.pack('<512f',math.cos(angle),math.sin(angle),*([0.0]*510))
            con.execute('INSERT INTO person_embeddings(person_id,embedding) VALUES(?,?)',(pid,vector))
        for fid,pid in con.execute('SELECT id,person_id FROM face').fetchall():
            angle=0.1 if pid is None else 0.0 if pid==1 else 0.2
            vector=struct.pack('<512f',math.cos(angle),math.sin(angle),*([0.0]*510))
            con.execute('INSERT INTO face_embeddings(face_id,person_id,embedding) VALUES(?,?,?)',(fid,pid if pid is not None else -1,vector))
print(mode)
