const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const vm = require('node:vm');

const script = readFileSync(require.resolve('../src/playback.js'), 'utf8');

function setup() {
  const song = [21, -77, '', 'Трек', 'Группа', 123];
  song[13] = 'add-hash/other';
  song[20] = 'code';
  const ap = { getCurrentAudio: () => song };
  const page = {
    ap, vk: { id: 8 }, navigator: {}, location: { hostname: 'vk.ru' },
    HTMLMediaElement: class {}, AbortController, AbortSignal, URLSearchParams, TextDecoder,
  };
  page.self = page.window = page.top = page;
  vm.runInNewContext(script, page);
  return { page, ap, bridge: page.belyashPlayer, song };
}

test('settings can distinguish an active session from a guest without a current track', () => {
  const { page, bridge, ap } = setup();
  ap.getCurrentAudio = () => null;
  assert.equal(bridge.snapshot().signed_in, true);
  page.vk.id = 0;
  assert.equal(bridge.snapshot().signed_in, false);
  delete page.vk;
  assert.equal(bridge.snapshot().signed_in, false);
});

test('reads mixed VK playlist formats and reports incomplete lists', () => {
  const { ap, song, bridge } = setup();
  const next = { audio: { fullId: '4_3', title: 'Второй', artist: 'Автор', duration: 135 } };
  ap.getCurrentPlaylist = () => ({ title: 'Микс', getAudios: () => [song, next], isShuffled: () => true });
  const list = bridge.queue();
  assert.equal(list.title, 'Микс');
  assert.equal(list.current, '-77_21');
  assert.equal(list.tracks[1].duration, 135);
  assert.equal(list.partial, false);
  assert.equal(list.shuffled, true);
  ap.getCurrentPlaylist = () => null;
  ap.getNextAudio = () => next;
  const partial = bridge.queue();
  assert.equal(partial.partial, true);
  assert.equal(partial.tracks.length, 2);
  assert.equal(partial.tracks[1].id, '4_3');
});

test('long playlists still include the current track', () => {
  const { ap, song, bridge } = setup();
  const songs = Array.from({ length: 3000 }, (_, i) => [i + 1, 15, '', 'Название', 'Исполнитель', 50]);
  songs.push(song);
  ap.getCurrentPlaylist = () => songs;
  const list = bridge.queue();
  assert.equal(list.tracks.length, 3001);
  assert.equal(list.tracks[0].id, '15_1');
  assert.equal(list.tracks.at(-1).id, list.current);
  assert.equal(list.partial, false);
});

const settle = () => new Promise(resolve => setImmediate(resolve));
const mySong = id => [id, 8, '', 'Трек ' + id, 'Группа', 123];

const libraryPage = (list, totalCount = list.length, hasMore = false) =>
  new Response('<!--' + JSON.stringify({payload: [0, [{ list, totalCount, hasMore }]]}));

test('my music paginates, keeps whole playback order and isolates search results', async () => {
  const { page, bridge, ap } = setup();
  const offsets = [];
  page.fetch = async (_, { body }) => {
    if (body.get('q')) return catalog([mySong(99)]);
    assert.equal(body.get('playlist_id'), '-1');
    const offset = Number(body.get('offset'));
    offsets.push(offset);
    return libraryPage(offset ? [mySong(2),mySong(3)] : [mySong(1),mySong(2)], 4, !offset);
  };
  await bridge.library(1,'mine');
  await bridge.search(2,'Трек');
  assert.deepEqual(offsets, [0,2]);
  const items = bridge.libraryResult(1).tracks;
  assert.deepEqual(Array.from(items, item => item.id), ['8_1','8_2','8_3']);
  assert.equal(bridge.searchResult(2).tracks[0].id,'8_99');
  let playlist, selected;
  ap.getPlaylist = () => ({mergeWith(data) { playlist = data; }});
  ap.playAudioItem = item => { selected = item; };
  assert.equal(await bridge.playLibrary(1,1,'8_2'),true);
  assert.equal(selected.audio,'8_2');
  assert.equal(playlist.title,'Мои треки');
  assert.deepEqual(Array.from(playlist.list,tuple => tuple[0]),[1,2,3]);
  page.vk.id = 42;
  assert.equal(bridge.libraryResult(1),null);
  assert.equal(await bridge.playLibrary(1,1,'8_2'),false);
});

test('playlist picker creates a playlist once and allows reading it without exposing access keys', async () => {
  const {page,bridge} = setup();
  const calls = [];
  page.fetch = async () => libraryPage([mySong(10),mySong(11)]);
  page.vkApi = {api: async (method,params) => {
    calls.push([method,params]);
    return { response: {owner_id:8,id:27,title:params.title, count:2,access_key:'internal'} };
  }};
  await bridge.library(7, 'mine');
  assert.equal(calls.length,0);
  const args = [7,'','  Лето & "осень"  ','  Новое  ',['8_10','8_11','8_10']];
  const first = bridge.savePlaylist(...args);
  assert.equal(await bridge.savePlaylist(...args),false);
  assert.equal(await first,true);
  assert.equal(await bridge.savePlaylist(...args),false);
  assert.equal(calls.length,1);
  assert.equal(calls[0][0], 'audio.createPlaylist');
  assert.deepEqual({...calls[0][1]},{owner_id:8,title:'Лето & "осень"',description:'Новое',audio_ids:'8_11,8_10'});
  const result = bridge.playlistResult(7);
  assert.equal(result.state,'ready');
  assert.equal(result.tracks[0].editable,true);
  assert.equal(JSON.stringify(result).includes('internal'),false);
  let source;
  page.fetch = async (_, {body}) => {
    source = [body.get('playlist_id'),body.get('access_hash')];
    return libraryPage([mySong(10),mySong(11)]);
  };
  await bridge.library(8,'album',result.tracks[0].id);
  assert.deepEqual(source,['27','internal']);
  assert.equal(bridge.libraryResult(8).tracks.length,2);
});

test('playlist directory handles repeated pages, private keys, followed playlists and owner-only changes', async () => {
  const {page,bridge} = setup();
  const calls = [];
  const items = [
    {owner_id:8,id:19,title:'Мой',count:0},
    {owner_id:8,id:20,title:'Подписка',count:22,original:{owner_id:-53,playlist_id:77,access_key:'private'}},
  ];
  page.vkApi = { api: async (method, params) => {
    if (method === 'audio.getPlaylists') return {count:6,items};
    calls.push([method,params]);
    return [{audio_id:10}];
  }};
  page.fetch = async () => catalog([]);
  await bridge.library(10,'lists');
  const result = bridge.libraryResult(10);
  assert.equal(result.partial,true);
  assert.equal(result.tracks.length,2);
  assert.equal(result.tracks[1].editable,false);
  assert.equal(JSON.stringify(result).includes('private'),false);
  let source;
  page.fetch = async (_, {body}) => {
    source=[body.get('owner_id'),body.get('playlist_id'),body.get('access_hash')];
    return libraryPage([mySong(10)]);
  };
  await bridge.library(11,'album','8_20');
  assert.deepEqual(source,['-53','77','private']);
  await bridge.library(12,'mine');
  assert.equal(await bridge.savePlaylist(12,'8_20','','',['8_10']),false);
  assert.equal(calls.length,0);
  await bridge.library(13,'mine');
  assert.equal(await bridge.savePlaylist(13,'8_19','','',['8_10']),true);
  assert.equal(calls[0][0],'audio.addToPlaylist');
  assert.deepEqual({...calls[0][1]}, {owner_id:8,playlist_id:19,audio_ids:'8_10'});
});

test('mismatched account, unknown tracks, empty title and unconfirmed saves never report success', async () => {
  const {page,bridge} = setup();
  page.fetch = async () => libraryPage([mySong(10)]);
  let sent = 0;
  page.vkApi = { api: async () => {sent++; return {error:{error_code:5}};} };
  await bridge.library(1,'mine');
  assert.equal(await bridge.savePlaylist(1,'','  ','',[]),false);
  await bridge.library(2,'mine');
  assert.equal(await bridge.savePlaylist(2,'','test','',['8_99']),false);
  await bridge.library(3,'mine');
  page.vk.id=9;
  assert.equal(await bridge.savePlaylist(3,'','test','',[]),false);
  assert.equal(sent,0);
  await bridge.library(4,'mine');
  assert.equal(await bridge.savePlaylist(4,'','test','',[]),false);
  assert.equal(sent,1);
  assert.equal(bridge.playlistResult(4).state,'failed');
});

const catalog = (...lists) => new Response('<!--' + JSON.stringify({
  payload: [0, ['', { playlists: lists.map(list => ({ list })) }]],
}));

test('search passes literal UTF-8 queries, removes duplicate tracks and exposes display fields only', async () => {
  const { page, bridge, song } = setup();
  const query = 'Кино & "Группа крови"';
  song[3] = 'Rock &amp; Roll';
  song[14] = 'https://sun1.userapi.com/small.jpg,https://sun1.userapi.com/big.jpg';
  song[24] = 'private';
  let request;
  page.fetch = async (url, opts) => {
    request = { url, section: opts.body.get('section'), q: opts.body.get('q') };
    return catalog([song, null], [song, mySong(9)]);
  };
  await bridge.search(11, query);
  assert.deepEqual(request, { url: '/al_audio.php?act=section', section: 'search', q: query });
  const result = bridge.searchResult(11);
  assert.equal(result.state, 'ready');
  assert.equal(result.tracks.length, 2);
  assert.deepEqual({ ...result.tracks[0] }, {
    title: 'Rock & Roll', artist: 'Группа', duration: 123, id: '-77_21', cover: 'https://sun1.userapi.com/small.jpg', save: 'ready',
  });
  assert.equal(bridge.searchResult(10), null);
});

function artistFixture() {
  const {bridge,page,ap} = setup();
  const artist = {id:'9876543210123456789', name:'Дуэт', domain:'duet',
    photo:[{width:135,url:'https://example.userapi.com/artist.jpg'}],can_follow:true,is_followed:false};
  const entry = {id:40, owner_id:-3, title:'Дебют', access_key:'internal', count:1, main_artists:[artist]};
  const song = {owner_id:-3, id:2, title:'Первая', artist:artist.name, duration:210,
    album:entry, url:'internal media', access_key:'internal key', track_code:'internal code'};
  const catalog = {
    artists:[{...artist, id:'1',is_followed:true},artist],
    catalog:{default_section:'main',sections:[{id:'empty'},{id:'main',blocks:[
      {data_type:'music_audios',audios_ids:['-3_2','-3_1','-3_2']},
      {data_type:'music_playlists',id:'releases',playlists_ids:['-3_40','-3_41'],next_from:'next'},
      {data_type:'music_playlists',id:'other',playlists_ids:['-3_43']},
    ]}]},
    audios:[{...song,id:1,title:'Вторая'},song,{...song,id:3,title:'Другая'}],
    playlists:[entry,{...entry,id:41,main_artists:[{name:'Дуэт',id:'1'}]},{...entry,id:43}],
  };
  const replies = {
    'audio.searchArtists':{items:[artist,artist,{...artist,id:Number(artist.id)},null],count:120},
    'catalog.getAudioArtist':catalog,
    'catalog.getBlockItems':{block:{playlists_ids:['-3_40','-3_42']},
      playlists:[entry,{...entry,id:42,title:'Новый альбом'}]},
    'audio.get':{count:1,items:[{owner_id:8,id:77,release_audio_id:'-3_2'}]},
    'audio.getPlaylistById':entry,
    'audio.followPlaylist':{owner_id:8,playlist_id:11},
    'audio.followArtist':1,
  };
  const calls = [];
  page.vkApi = {api: async (method,params) => {
    calls.push([method,{...params}]);
    if (!(method in replies)) throw new Error('unexpected API call');
    return {response:await replies[method]};
  }};
  const id = 'artist:' + artist.id;
  page.fetch = async (url,{body}) => {
    assert.equal(url,'/al_audio.php?act=reload_audios');
    assert.equal(body.get('audio_ids'),'-3_2,-3_1');
    const list = catalog.audios.map(s => {
      const raw = [s.id,s.owner_id,'',s.title,s.artist,s.duration];
      raw[19] = [entry.owner_id,entry.id,entry.access_key];
      raw[24] = s.access_key;
      return raw;
    });
    return new Response('<!--' + JSON.stringify({payload:[0,[list]]}));
  };
  const open = async () => {
    await bridge.search(10,'Дуэт','artists',1);
    assert.equal(await bridge.openSearch(11,10,0,id),true);
    return bridge.searchResult(11);
  };
  const follow = token => bridge.editRow(token,'search_header',11,0,id,'subscribe');
  return {bridge,page,ap,artist,calls,replies,open,id,follow};
}

test('artist search preserves long IDs, resolves popular tracks and albums in catalog order, plays both', async () => {
  const {bridge,page,ap,artist,calls,open,id} = artistFixture();
  const profile = await open();
  const hits = bridge.searchResult(10);
  assert.equal(hits.more,true);
  assert.equal(hits.tracks.length,1);
  assert.equal(hits.tracks[0].id,id);
  assert.equal(hits.tracks[0].is_artist,true);
  assert.equal(hits.tracks[0].cover,artist.photo[0].url);
  assert.deepEqual(calls[0],['audio.searchArtists',{q:'Дуэт',count:50,offset:50}]);
  assert.equal(calls[1][1].artist_id,artist.id);
  assert.equal(calls[2][1].block_id,'releases');
  assert.equal(calls[2][1].start_from,'next');
  assert.deepEqual(Array.from(profile.tracks,t=>t.id),['-3_2','-3_1']);
  assert.equal(profile.tracks[0].save,'saved');
  assert.deepEqual(Array.from(profile.releases,a=>a.id),['-3_40','-3_42']);
  assert.equal(profile.album.followable,true);
  assert.equal(JSON.stringify([hits,profile]).includes('internal'),false);
  let queue,played;
  ap.getPlaylist = () => ({mergeWith(data){queue=data;}});
  ap.playAudioItem = item => {played=item;};
  assert.equal(await bridge.playResult(11,1,'-3_1'),true);
  assert.equal(played.audio,'-3_1');
  assert.deepEqual(Array.from(queue.list,t=>t[0]),[2,1]);
  assert.equal(queue.list[0][24],'internal key');
  page.fetch = async (_, {body}) => {
    assert.equal(body.get('playlist_id'),'40');
    assert.equal(body.get('access_hash'),'internal');
    return libraryPage([mySong(4)],1,false);
  };
  assert.equal(await bridge.openSearch(12,11,0,'-3_2'),false);
  assert.equal(await bridge.openSearch(12,11,0,'-3_40'),true);
  assert.equal(await bridge.playResult(12,0,'8_4'),true);
  assert.equal(played.audio,'8_4');
  assert.equal(await bridge.editRow(1,'artist_albums',11,0,'-3_40','follow'),true);
  assert.equal(bridge.searchResult(12).album.followable,false);
  assert.equal(bridge.searchResult(11).releases[0].followable,false);
  assert.equal(bridge.searchResult(11).album.followable,true);
  await bridge.search(13,'','tracks');
  assert.equal(bridge.searchResult(11),null);
  assert.equal(bridge.searchResult(12),null);
});

test('links preserve separate credits, open the selected artist, and keep the original album queue playable',async () => {
  const {bridge,page,ap,artist,calls,replies} = artistFixture();
  const song = mySong(21);
  song[17]=[{id:'12',name:'A, B'}];
  song[18]=[artist,artist];
  ap.getCurrentAudio = () => song;
  ap.getCurrentPlaylist = () => [song];
  const album = replies['audio.getPlaylistById'];
  replies['audio.getById']=[{owner_id:8,id:21,album,release_audio_id:'-3_2'}];
  const originalFetch=page.fetch;
  const raw = i => [i,-3,'','Название','Дуэт',135];
  page.fetch = async (url,params) => {
    if(url.endsWith('reload_audios')) return originalFetch(url,params);
    if(url.endsWith('section') && params.body.has('q')) return catalog([song]);
    assert.equal(params.body.get('playlist_id'),'40');
    assert.equal(params.body.get('access_hash'),'internal');
    return libraryPage([raw(1),raw(2)]);
  };
  await bridge.search(10,'Дуэт');
  for (const track of [bridge.snapshot().track,bridge.queue().tracks[0],bridge.searchResult(10).tracks[0]]) {
    assert.deepEqual(Array.from(track.credits,c=>[c.id,c.name]),[['12','A, B'],[artist.id,artist.name]]);
  }
  let played;
  ap.getPlaylist=()=>({mergeWith(){}});
  ap.playAudioItem = item => {played=item;};
  assert.equal(await bridge.openTrackLink(11,'8_21',null),true);
  const release = bridge.searchResult(11);
  assert.equal(release.album.id,'-3_40');
  assert.equal(release.focus,1);
  assert.equal(JSON.stringify(release).includes('internal'),false);
  assert.equal(await bridge.openTrackLink(12,'8_21',artist.id),true);
  assert.equal(bridge.searchResult(12).album.id,'artist:'+artist.id);
  assert.equal(bridge.searchResult(12).album.title,artist.name);
  assert.equal(calls.find(([m])=>m==='catalog.getAudioArtist')[1].artist_id,artist.id);
  assert.equal(played,undefined);
  bridge.closeDetail(12);
  assert.equal(bridge.searchResult(12),null);
  assert.equal(await bridge.playResult(11,1,'-3_2'),true);
  assert.equal(played.audio,'-3_2');
  assert.equal(bridge.searchResult(10).tracks[0].id,'8_21');
});

test('missing albums and ambiguous artist names do not open unrelated releases or change playback',async () => {
  const {bridge,page} = setup();
  const song = {owner_id:8,id:21,artist:'Дуэт'};
  page.vkApi={api:async method=>{
    if(method==='audio.getById') return {items:[song]};
    if(method==='audio.searchArtists') return {items:[{id:'4',name:'Дуэт'},{id:'5',name:'Дуэт'}]};
    throw new Error('unexpected request');
  }};
  for(const [serial,artistId] of [[11,null],[12,'']]){
    assert.equal(await bridge.openTrackLink(serial,'8_21',artistId),false);
    assert.equal(bridge.searchResult(serial).missing,true);
  }
  assert.equal(await bridge.openTrackLink(13,'8_42',null),false);
  assert.equal(bridge.searchResult(13).state,'failed');
  page.vk.id=9;
  assert.equal(bridge.searchResult(11),null);
});

test('library follows the VK artist list through all offsets, keeping exact IDs and distinct namesakes',async () => {
  const {bridge,page} = setup();
  const a = {name:'Группа',id:'90071992547409930',photo:[{width:135,url:'https://example.userapi.com/a.jpg'}]};
  const b = {...a,id:'90071992547409931'};
  const offsets = [];
  page.vkApi = {api: async (method,{offset}) => {
    assert.equal(method,'audio.getFollowedArtists');
    offsets.push(offset);
    return {response:offset === 0 ? {artists:[a,a],has_next:true} : {artists:[a,b],has_next:false}};
  }};
  await bridge.library(1,'artists');
  const result = bridge.libraryResult(1);
  assert.deepEqual(offsets,[0,2]);
  assert.equal(result.partial,false);
  assert.deepEqual(Array.from(result.tracks,t=>t.id),['artist:'+a.id,'artist:'+b.id]);
  assert.ok(result.tracks.every(t=>t.followed && t.is_artist && !t.followable && !t.save));
  assert.equal(await bridge.playLibrary(1,0,'artist:'+a.id),false);
  page.vkApi.api=async()=>({artists:[],has_next:false});
  await bridge.library(2,'artists');
  assert.equal(bridge.libraryResult(2).state,'ready');
  assert.equal(bridge.libraryResult(2).tracks.length,0);
  page.vkApi.api=async()=>({artists:[a],has_next:true});
  await bridge.library(3,'artists');
  assert.equal(bridge.libraryResult(3).partial,true);
  assert.equal(bridge.libraryResult(3).tracks.length,1);
});

test('unsubscribing in the list or artist profile updates both views without affecting songs',async () => {
  const {bridge,artist,replies,calls,id} = artistFixture();
  artist.is_followed=true;
  replies['audio.getFollowedArtists']={artists:[artist,{name:'Вторая группа',id:'52'}],has_next:false};
  replies['audio.unfollowArtist']=1;
  await bridge.library(10,'artists');
  assert.equal(await bridge.openTrackLink(11,id,artist.id),true);
  assert.equal(bridge.searchResult(11).album.followed,true);
  assert.equal(calls.some(([m])=>m==='audio.unfollowArtist'),false);
  const drop=(token,source='library',serial=10)=>bridge.editRow(token,source,serial,0,id,'unsubscribe');
  assert.equal(await drop(1,'library',9),false);
  assert.equal(await bridge.editRow(2,'library',10,1,id,'unsubscribe'),false);
  const first=drop(3);
  assert.equal(await drop(4),false);
  assert.equal(await first,true);
  assert.equal(bridge.editResult(3).album.followed,false);
  assert.equal(bridge.searchResult(11).album.followable,true);
  assert.equal(bridge.libraryResult(10).tracks[0].id,'artist:52');
  assert.equal(await drop(5),false);
  assert.equal(await bridge.editRow(6,'search_header',11,0,id,'subscribe'),true);
  assert.equal(bridge.libraryResult(10).tracks[0].id,id);
  assert.equal(await drop(7,'search_header',11),true);
  assert.equal(bridge.libraryResult(10).tracks.length,1);
  assert.deepEqual(calls.filter(([m])=>m==='audio.unfollowArtist'),
    Array(2).fill(['audio.unfollowArtist',{artist_id:artist.id}]));
});

test('unconfirmed unsubscribe preserves the list, retries check VK, and account changes reject writes',async () => {
  const {bridge,page,artist,replies,calls,id} = artistFixture();
  artist.is_followed=true;
  replies['audio.getFollowedArtists']={artists:[artist],has_next:false};
  replies['audio.unfollowArtist']={id:'52',is_followed:false};
  await bridge.library(9,'artists');
  const drop=n=>bridge.editRow(n,'library',9,0,id,'unsubscribe');
  assert.equal(await drop(1),false);
  assert.equal(bridge.editResult(1).state,'failed');
  assert.equal(bridge.libraryResult(9).tracks[0].followed,true);
  artist.is_followed=false;
  assert.equal(await drop(2),true);
  assert.equal(bridge.libraryResult(9).tracks.length,0);
  await bridge.library(9,'artists');
  page.vk.id=9;
  assert.equal(await drop(3),false);
  assert.equal(calls.filter(([m])=>m==='audio.unfollowArtist').length,1);
});

test('artist albums remain available after a failed track request and pagination failure',async () => {
  const {page,replies,open} = artistFixture();
  page.fetch = async () => new Response('',{status:500});
  replies['catalog.getBlockItems']={};
  const result = await open();
  assert.equal(result.songs_failed,true);
  assert.equal(result.partial,true);
  assert.equal(result.tracks.length,0);
  assert.equal(result.releases.length,1);
});

test('artist subscription is explicit, guarded against double clicks and tied to the exact profile',async () => {
  const {bridge,calls,open,id,follow,artist} = artistFixture();
  await open();
  assert.equal(await bridge.editRow(1,'search',10,0,id,'subscribe'),false);
  assert.equal(await bridge.editRow(2,'search_header',11,0,'artist:1','subscribe'),false);
  const pending = follow(3);
  assert.equal(await follow(4),false);
  assert.equal(await pending,true);
  assert.equal(bridge.editResult(3).album.followed,true);
  assert.equal(bridge.searchResult(11).album.followable,false);
  assert.equal(await follow(5),false);
  assert.deepEqual(calls.filter(([m])=>m==='audio.followArtist'),[['audio.followArtist',{artist_id:artist.id}]]);
});

test('artist follow checks ambiguous replies, skips saved and unavailable artists, rejects stale accounts',async () => {
  const {bridge,calls,open,page,follow,artist,replies} = artistFixture();
  artist.can_follow=false;
  assert.equal((await open()).album.followable,false);
  assert.equal(await follow(1),false);
  artist.can_follow=true;
  artist.is_followed=true;
  assert.equal((await open()).album.followed,true);
  assert.equal(await follow(2),false);
  artist.is_followed=false;
  await open();
  replies['audio.followArtist']={id:'1',is_followed:true};
  assert.equal(await follow(3),false);
  assert.equal(bridge.editResult(3).state,'failed');
  artist.is_followed=true;
  assert.equal(await follow(4),true);
  assert.equal(bridge.editResult(4).album.followed,true);
  artist.is_followed=false;
  await open();
  page.vk.id=9;
  assert.equal(await follow(5),false);
  assert.equal(bridge.searchResult(11),null);
  assert.equal(calls.filter(([m])=>m==='audio.followArtist').length,1);
});

for (const kind of ['albums','playlists']) {
  test(kind + ' search opens the collection, plays its full queue and follows once',async () => {
    const {bridge,page,ap} = setup();
    const album = kind === 'albums';
    const entry = {
      id:91,owner_id:-9,title:'A &amp; B',type:album?'album':'ugc',count:3,access_key:'internal',
      photo:{photo_135:'https://example.userapi.com/cover.jpg'},
      ...(album?{main_artists:[{name:'Дуэт'}],year:2025}:{}),
    };
    const calls = [];
    page.vkApi = {api: async (method,params) => {
      calls.push([method,{...params}]);
      if (method.startsWith('audio.search')) return {response:{
        items:[entry,entry,null],count:111,groups:[{id:9,name:'Сообщество'}],
      }};
      if (method === 'audio.getPlaylistById') return {response:entry};
      if (method === 'audio.followPlaylist') return {response:{owner_id:8,playlist_id:60}};
      throw new Error('unexpected API call');
    }};
    const offsets = [];
    page.fetch = async (_, {body}) => {
      assert.equal(body.get('owner_id'),'-9');
      assert.equal(body.get('playlist_id'),'91');
      assert.equal(body.get('access_hash'),'internal');
      const offset=Number(body.get('offset'));
      offsets.push(offset);
      return libraryPage((offset?[3]:[1,2]).map(mySong),3,!offset);
    };
    await bridge.search(5,'тема & 2025',kind,1);
    const result = bridge.searchResult(5);
    assert.deepEqual(calls[0],[album?'audio.searchAlbums':'audio.searchPlaylists',
      {q:'тема & 2025',count:50,offset:50,extended:1}]);
    assert.equal(result.more,true);
    assert.equal(result.tracks.length,1);
    assert.equal(result.tracks[0].title,'A & B');
    assert.equal(result.tracks[0].artist,album?'Дуэт · 2025 · 3 трека':'Сообщество · 3 трека');
    assert.equal(result.tracks[0].followable,true);
    assert.equal(JSON.stringify(result).includes('internal'),false);
    assert.equal(await bridge.playResult(5,0,'-9_91'),false);
    assert.equal(await bridge.openSearch(6,4,0,'-9_91'),false);
    assert.equal(await bridge.openSearch(6,5,0,'-9_92'),false);
    assert.equal(await bridge.openSearch(6,5,0,'-9_91'),true);
    assert.deepEqual(offsets,[0,2]);
    const detail = bridge.searchResult(6);
    assert.equal(detail.album.title,'A & B');
    assert.equal(detail.tracks.length,3);
    assert.equal(JSON.stringify(detail).includes('internal'),false);
    let merged,played;
    const temp = {mergeWith(data){merged = data;}};
    ap.getPlaylist = () => temp;
    ap.getCurrentAudio = () => mySong(2);
    ap.playAudioItem = item => {played=item;};
    assert.equal(await bridge.playResult(6,1,'8_2'),true);
    assert.equal(played.audio,'8_2');
    assert.equal(played.context,'audio_playlist');
    assert.equal(merged.title,'A & B');
    assert.deepEqual(Array.from(merged.list, track=>track[0]),[1,2,3]);
    const from = album ? ['search_header',6] : ['search',5];
    assert.equal(await bridge.editRow(1,...from,0,'-9_91','follow'),true);
    assert.equal(bridge.searchResult(5).tracks[0].followable,false);
    assert.equal(bridge.searchResult(6).album.followable,false);
    assert.equal(await bridge.editRow(2,'search_header',6,0,'-9_91','follow'),false);
    assert.equal(await bridge.editRow(3,'search',5,0,'-9_91','discard'),false);
    assert.deepEqual(calls.slice(1).map(c=>c[0]),['audio.getPlaylistById','audio.followPlaylist']);
    assert.deepEqual(calls[2][1],{owner_id:-9,playlist_id:91,access_key:'internal'});
    await bridge.search(7,'','tracks');
    assert.equal(bridge.searchResult(6),null);
    assert.equal(await bridge.playResult(6,1,'8_2'),false);
  });
}

test('search never adds own, restricted or already saved collections, or stale accounts', async () => {
  const {bridge,page} = setup();
  const calls = [];
  page.vkApi = {api:async (method) => {
    calls.push(method);
    return {count:4,items:[{id:1,owner_id:8},{id:2,owner_id:-1,is_following:true},
      {id:3,owner_id:-1,permissions:{follow:false}},{id:4,owner_id:-1}]};
  }};
  await bridge.search(1,'А','playlists');
  const rows = bridge.searchResult(1).tracks;
  assert.equal(rows[2].restricted,true);
  for (let index=0;index<4;index++) {
    if(index===3)page.vk.id = 99;
    assert.equal(await bridge.editRow(index+1,'search',1,index,rows[index].id,'follow'),false);
  }
  assert.deepEqual(calls,['audio.searchPlaylists']);
});

test('new search supersedes the prior collection even if its tracks arrive late', async () => {
  const {bridge,page} = setup();
  page.vkApi = {api:async method => method === 'audio.getPlaylistById'?{id:31,owner_id:-9}:
    {count:1,items:[{id:31,owner_id:-9}]}};
  let resolve;
  page.fetch = () => new Promise(done=>{resolve=done;});
  await bridge.search(11,'А','albums');
  const opening=bridge.openSearch(12,11,0,'-9_31');
  await bridge.search(13,'Б','playlists');
  resolve(libraryPage([mySong(22)]));
  assert.equal(await opening,false);
  assert.equal(bridge.searchResult(12),null);
  assert.equal(bridge.searchResult(13).tracks[0].id,'-9_31');
});

test('VK title escapes are decoded consistently in search, playback and queue', async () => {
  const { ap, page, bridge, song } = setup();
  song[3] = 'Новый звук&#039;2021 &amp; Live &#246; &#x1F3B5; &#99999999;';
  song[4] = 'Rock&#39;n&#39;Roll';
  ap.getCurrentPlaylist = () => [song];
  page.fetch = async () => catalog([song]);
  await bridge.search(1, 'Новый звук');
  for (const track of [bridge.searchResult(1).tracks[0], bridge.snapshot().track, bridge.queue().tracks[0]]) {
    assert.equal(track.title, "Новый звук'2021 & Live ö 🎵 &#99999999;");
    assert.equal(track.artist, "Rock'n'Roll");
  }
});

test('search plays the selected result with the result list as a temporary VK queue', async () => {
  const { page, bridge, ap } = setup();
  page.fetch = async () => catalog([mySong(10), mySong(11)]);
  let playlist, selected, paused = 0;
  ap.getPlaylist = type => type === 'temp' && { mergeWith(data) { playlist = data; } };
  ap.playAudioItem = item => { selected = item; };
  await bridge.search(3, 'Трек');
  assert.equal(await bridge.playResult(2, 1, '8_11'), false);
  assert.equal(await bridge.playResult(3, 0, '8_11'), false);
  assert.equal(await bridge.playResult(3, 1, '8_11'), true);
  assert.equal(selected.audio, '8_11');
  assert.deepEqual(Array.from(playlist.list, tuple => tuple[0]), [10, 11]);
  ap.getCurrentAudio = () => mySong(11);
  ap._isPlaying = true;
  ap.pause = () => { paused++; };
  await bridge.playResult(3, 1, '8_11');
  assert.equal(paused, 1);
});

test('late results, empty queries, login and network failure stay separate', async () => {
  const { page, bridge } = setup();
  let finish;
  page.fetch = () => new Promise(resolve => { finish = resolve; });
  const pending = bridge.search(1, 'старый');
  assert.equal(bridge.searchResult(1).state, 'loading');
  page.fetch = async () => catalog([]);
  await bridge.search(2, 'новый');
  finish(catalog([mySong(1)]));
  await pending;
  assert.equal(bridge.searchResult(1), null);
  assert.equal(bridge.searchResult(2).tracks.length, 0);
  assert.equal(bridge.searchResult(2).state, 'ready');
  page.fetch = async () => { throw Error('offline'); };
  await bridge.search(3, '  ');
  assert.equal(bridge.searchResult(3).state, 'ready');
  await bridge.search(4, 'музыка');
  assert.equal(bridge.searchResult(4).state, 'failed');
  page.vk.id = 0;
  await bridge.search(5, 'музыка');
  assert.equal(bridge.searchResult(5).state, 'login');
});

test('one restored song expands to the entire library, including earlier and later pages', async () => {
  const { ap, page, bridge } = setup();
  let playing = mySong(3);
  ap.getCurrentAudio = () => playing;
  ap.getCurrentPlaylist = () => ({ title: 'Мои треки', list: [playing] });
  const offsets = [];
  page.fetch = async (path, { body }) => {
    assert.equal(path, '/al_audio.php?act=load_section');
    assert.equal(body.get('playlist_id'), '-1');
    assert.equal(body.get('owner_id'), '8');
    const offset = Number(body.get('offset'));
    offsets.push(offset);
    const list = [1, 2, 3, 4, 5].slice(offset, offset + 2).map(mySong);
    const payload = [0, [{ list, totalCount: 5, hasMore: offset < 4 }]];
    return new Response('<!--' + JSON.stringify({ payload }));
  };
  assert.equal(bridge.queue().loading, true);
  await settle();
  const result = bridge.queue(false);
  assert.deepEqual(offsets, [0, 2, 4]);
  assert.deepEqual(Array.from(result.tracks, track => track.id), ['8_1', '8_2', '8_3', '8_4', '8_5']);
  assert.equal(result.current, '8_3');
  assert.equal(result.tracks[2].title, 'Трек 3');
  assert.equal(result.loading, false);
  assert.equal(result.partial, false);
  playing = mySong(4);
  assert.equal(bridge.queue().current, '8_4');
  assert.equal(bridge.queue().tracks.length, 5);
  assert.equal(offsets.length, 3);
});

test('chooses a longer matching list even if getAudios only returns the current song', () => {
  const { ap, song, bridge } = setup();
  ap.getCurrentPlaylist = () => ({
    getAudios: () => [song], items: [mySong(1), song, mySong(3)],
    tracks: [mySong(1), mySong(2), mySong(3), mySong(4)],
  });
  const list = bridge.queue();
  assert.equal(list.tracks.length, 3);
  assert.equal(list.tracks[1].id, list.current);
});

test('a late native list replaces the fallback without switching songs', () => {
  const { ap, song, bridge } = setup();
  ap.getPrevAudio = () => mySong(1);
  ap.getNextAudio = () => mySong(2);
  const initial = bridge.queue();
  assert.deepEqual(Array.from(initial.tracks, track => track.id), ['8_1', '-77_21', '8_2']);
  assert.equal(initial.loading, true);
  ap.getCurrentPlaylist = () => [mySong(4), mySong(1), song, mySong(2)];
  assert.equal(bridge.queue(false).loading, false);
  assert.equal(bridge.queue(false).tracks.length, 4);
});

test('uses the VK page API when a section is unavailable and isolates other playlists', async () => {
  const { ap, page, bridge } = setup();
  ap.getCurrentAudio = () => mySong(2);
  page.fetch = async () => new Response('', { status: 403 });
  const calls = [];
  page.vkApi = { api: async (method, params) => {
    calls.push([method, params.offset]);
    return { response: { count: 3, items: params.offset ? [mySong(3)] : [mySong(1), mySong(2)] } };
  } };
  bridge.queue();
  await settle();
  assert.equal(bridge.queue(false).tracks.length, 3);
  assert.deepEqual(calls, [['audio.get', 0], ['audio.get', 2]]);
  ap.getCurrentPlaylist = () => ({ title: 'Мой альбом', list: [mySong(2), mySong(4)] });
  assert.equal(bridge.queue().tracks.length, 2);
  assert.equal(bridge.queue().tracks[1].id, '8_4');
});

test('queue plays the chosen row, toggles the active one and rejects stale clicks', async () => {
  const { ap, song, bridge } = setup();
  const playlist = { title:'Микс', list:[song,mySong(11)] };
  ap.getCurrentPlaylist = () => playlist;
  const calls = [];
  ap.playAudioItem = ({audio,playlist}) => calls.push([audio,playlist]);
  ap._isPlaying = true;
  ap.pause = () => calls.push('pause');
  bridge.queue();
  assert.equal(await bridge.playQueue(0,'-77_21','-77_21'),true);
  assert.equal(await bridge.playQueue(0,'8_11','-77_21'),false);
  assert.equal(await bridge.playQueue(1,'8_11','-77_21'),true);
  ap.getCurrentAudio = () => mySong(7);
  assert.equal(await bridge.playQueue(1,'8_11','-77_21'),false);
  assert.deepEqual(calls,['pause',['8_11',playlist]]);
});

test('a queue expanded from a single song plays the full library in order', async () => {
  const { ap, bridge, page } = setup();
  const list = [1,2,3].map(mySong);
  const playlist = {title:'Мои треки',list:[list[1]]};
  ap.getCurrentAudio = () => list[1];
  ap.getCurrentPlaylist = () => playlist;
  page.fetch = async () => libraryPage(list);
  let merged, played;
  ap.getPlaylist = () => ({mergeWith: data => {merged=data;}});
  ap.playAudioItem = ({audio}) => {played=audio;};
  bridge.queue();
  await settle();
  bridge.queue(false);
  assert.equal(await bridge.playQueue(2,'8_3','8_2'),true);
  assert.deepEqual(Array.from(merged.list, t=>t[0]),[1,2,3]);
  assert.equal(played,'8_3');
});

test('row controls add, remove and restore the selected song without playing it', async () => {
  const { page, bridge, ap } = setup();
  const calls = [];
  ap.playAudioItem = ap.pause = ap.play = () => calls.push('playback');
  page.fetch = async () => catalog([[45,-9,'','Песня','Певец',123]]);
  page.vkApi = {api: async (method, params) => {
    calls.push([method,params.owner_id,params.audio_id]);
    return method === 'audio.delete' ? 1 : method === 'audio.add' ? 234 : {owner_id:8,id:234};
  }};
  await bridge.search(11,'Песня');
  const edit = (n,op) => bridge.editRow(n,'search',11,0,'-9_45',op);
  assert.equal(await bridge.editRow(1,'search',10,0,'-9_45','add'),false);
  assert.equal(await edit(2,'add'),true);
  assert.equal(bridge.searchResult(11).tracks[0].save,'saved');
  assert.equal(await edit(3,'remove'),true);
  assert.equal(bridge.editResult(3).save,'removed');
  assert.equal(await edit(4,'restore'),true);
  assert.equal(bridge.editResult(4).save,'saved');
  assert.equal(bridge.snapshot().track.id,'-77_21');
  assert.deepEqual(calls,[['audio.add',-9,45],['audio.delete',8,234],['audio.restore',8,234]]);
});

test('album removal targets the saved copy only, derived releases expose just their saved songs', async () => {
  const { page, bridge } = setup();
  const album = {id:55,owner_id:-9,title:'Альбом'};
  const calls = [];
  page.vkApi = {api: async (method, params) => {
    if (method === 'audio.getPlaylists') {
      assert.equal(params.filters,'albums');
      return {count:1,items:[{id:19,owner_id:8,title:'Подписка',original:{owner_id:-53,playlist_id:77},
        is_following:true,followed:{owner_id:8,playlist_id:19},permissions:{delete:false}}]};
    }
    if (method === 'audio.get') return {count:3,items:[
      {id:1,owner_id:8,album},{id:3,owner_id:8,album},
      {id:4,owner_id:8,album:{id:77,owner_id:-53,title:'Подписка'}}]};
    calls.push([method,params.owner_id,params.playlist_id]);
    return {response:1};
  }};
  await bridge.library(1,'albums');
  const rows = bridge.libraryResult(1).tracks;
  assert.equal(rows.length,2);
  assert.equal(rows[0].removable,true);
  assert.equal(rows[0].album,true);
  assert.equal(rows[1].removable,false);
  assert.equal(rows[1].my_tracks,true);
  assert.equal(await bridge.editRow(1,'library',1,1,'-9_55','discard'),false);
  assert.equal(await bridge.editRow(2,'library',1,0,'8_19','discard'),true);
  assert.equal(await bridge.editRow(3,'library',1,0,'8_19','discard'),false);
  assert.deepEqual(calls,[['audio.deletePlaylist',8,19]]);
  page.fetch = async () => libraryPage([1,2,3,4].map(mySong));
  await bridge.library(2,'album_mine','-9_55');
  assert.deepEqual(Array.from(bridge.libraryResult(2).tracks,t=>[t.id,t.save]),[['8_1','saved'],['8_3','saved']]);
});

function albumFixture() {
  const { page, bridge, ap } = setup();
  const release = {id:55,owner_id:-9,title:'Альбом',access_key:'private'};
  const track = [31,-9,'','Песня','Исполнитель',261];
  track[19] = [-9,55,'private'];
  const another = [...track];
  another[0] = 32;
  const library = [{id:901,owner_id:8,release_audio_id:'-9_31',album:release}];
  const calls = [];
  const answers = {
    'audio.getPlaylistById': {...release,is_following:false},
    'audio.followPlaylist': {owner_id:8,playlist_id:101},
    'audio.deletePlaylist': 1,
    'audio.delete': 1,
    'audio.restore': {owner_id:8,id:901},
  };
  page.vkApi = {api: async (method,params) => {
    if (method === 'audio.getPlaylists') return {count:0,items:[]};
    if (method === 'audio.get') return {count:library.length,items:library};
    if (method !== 'audio.getPlaylistById') calls.push([method,{...params}]);
    return {response:answers[method]};
  }};
  page.fetch = async (_, {body}) => body.get('q') ? catalog([track,another]) : libraryPage([track,another]);
  ap.getCurrentAudio = () => track;
  const open = async () => {
    await bridge.library(1,'albums');
    await bridge.library(2,'album','-9_55');
    return bridge.libraryResult(2);
  };
  return {page,bridge,library,calls,answers,open};
}

test('release_audio_id matches an existing library copy across album, playback and search', async () => {
  const {bridge,open,calls,page} = albumFixture();
  await bridge.search(11,'Песня');
  assert.equal(bridge.searchResult(11).tracks[0].save,'saved');
  const result = await open();
  assert.equal(result.tracks[0].library_id,'8_901');
  assert.equal(result.tracks[0].save,'saved');
  assert.equal(result.tracks[1].save,'ready'); // Same title, artist, album and duration, different recording.
  assert.equal(bridge.snapshot().track.save,'saved');
  await bridge.saveTrack('-9_31');
  assert.equal(await bridge.editRow(1,'library',2,0,'-9_31','add'),false);
  assert.equal(calls.length,0);
  assert.equal(await bridge.editRow(2,'library',2,0,'-9_31','remove'),true);
  assert.equal(bridge.snapshot().track.save,'removed');
  assert.equal(await bridge.editRow(3,'library',2,0,'-9_31','restore'),true);
  assert.deepEqual(calls,[
    ['audio.delete',{owner_id:8,audio_id:901}],
    ['audio.restore',{owner_id:8,audio_id:901}],
  ]);
  page.vk.id = 42;
  assert.equal(bridge.snapshot().track.save,'unavailable');
  await settle();
  assert.equal(bridge.snapshot().track.save,'ready');
});

test('a restored album recording checks library membership before enabling add', async () => {
  const {bridge,calls} = albumFixture();
  assert.equal(bridge.snapshot().track.save,'unavailable');
  await bridge.saveTrack('-9_31');
  await settle();
  assert.equal(bridge.snapshot().track.save,'saved');
  assert.equal(calls.length,0);
});

test('an ambiguous release cannot delete a random saved copy or create another duplicate', async () => {
  const {bridge,open,library,calls} = albumFixture();
  library.push({...library[0],id:902});
  const result = await open();
  assert.equal(result.tracks[0].save,'saved_readonly');
  assert.equal(await bridge.editRow(1,'library',2,0,'-9_31','remove'),false);
  assert.equal(await bridge.editRow(2,'library',2,0,'-9_31','add'),false);
  assert.equal(calls.length,0);
});

test('the album button subscribes once without copying songs and removes only the subscription', async () => {
  const {bridge,open,calls} = albumFixture();
  const result = await open();
  assert.equal(result.album.followable,true);
  assert.equal(JSON.stringify(result).includes('private'),false);
  const follow = token => bridge.editRow(token,'album',2,0,'-9_55','follow');
  const pending = follow(1);
  assert.equal(await follow(2),false);
  assert.equal(await pending,true);
  assert.equal(bridge.editResult(1).album.removable,true);
  assert.equal(await follow(3),false);
  assert.equal(await bridge.editRow(4,'album',2,0,'-9_55','discard'),true);
  assert.equal(bridge.editResult(4).album.followable,true);
  assert.equal(bridge.libraryResult(2).tracks[0].save,'saved');
  assert.deepEqual(calls,[
    ['audio.followPlaylist',{owner_id:-9,playlist_id:55,access_key:'private'}],
    ['audio.deletePlaylist',{owner_id:8,playlist_id:101}],
  ]);
});

test('album list verifies existing subscriptions before adding and rejects invalid confirmations', async () => {
  const {bridge,calls,answers,page} = albumFixture();
  await bridge.library(1,'albums');
  const follow = token => bridge.editRow(token,'library',1,0,'-9_55','follow');
  assert.equal(await bridge.editRow(1,'library',99,0,'-9_55','follow'),false);
  answers['audio.followPlaylist'] = {owner_id:9,playlist_id:101};
  assert.equal(await follow(2),false);
  assert.equal(bridge.editResult(2).state,'failed');
  await bridge.library(1,'albums');
  answers['audio.getPlaylistById'].is_following = true;
  answers['audio.getPlaylistById'].followed = {owner_id:8,playlist_id:305};
  assert.equal(await follow(3),true);
  assert.equal(bridge.editResult(3).album.removable,true);
  page.vk.id = 42;
  assert.equal(await bridge.editRow(4,'library',1,0,'-9_55','discard'),false);
  assert.equal(calls.length,1);
});

test('playlist removal rejects foreign playlists, changed accounts and unconfirmed results', async () => {
  const { page, bridge } = setup();
  const calls = [];
  page.vkApi = {api: async (method, params) => {
    if (method === 'audio.getPlaylists') return {count:2,items:[{id:9,owner_id:8},{id:5,owner_id:-4}]};
    calls.push([method,params.owner_id,params.playlist_id]);
    return {response:0};
  }};
  await bridge.library(4,'lists');
  assert.equal(await bridge.editRow(1,'library',4,1,'-4_5','discard'),false);
  assert.equal(await bridge.editRow(2,'library',4,0,'8_9','discard'),false);
  assert.equal(bridge.editResult(2).state,'failed');
  page.vk.id = 23;
  assert.equal(await bridge.editRow(3,'library',4,0,'8_9','discard'),false);
  assert.deepEqual(calls,[['audio.deletePlaylist',8,9]]);
});

test('saving rejects stale and duplicate clicks and requires confirmation', async () => {
  const { page, bridge } = setup();
  const requests = [];
  page.fetch = async (path, options) => {
    requests.push({ path, options });
    const copy = mySong(9);
    copy[13] = '///delete///restore';
    return { ok: true, text: async () => '<!--' + JSON.stringify({ payload: [0, [[...copy]]] }) };
  };
  await bridge.saveTrack('-77_1');
  assert.equal(requests.length, 0);
  const first = bridge.saveTrack('-77_21');
  assert.equal(bridge.snapshot().track.save, 'saving');
  await Promise.all([first, bridge.saveTrack('-77_21')]);
  await bridge.saveTrack('-77_21');
  assert.equal(requests.length, 1);
  assert.equal(requests[0].options.body.get('hash'), 'add-hash');
  assert.equal(requests[0].options.body.get('audio_owner_id'), '-77');
  assert.equal(bridge.snapshot().track.save, 'saved');
  await bridge.removeTrack('-77_21');
  assert.equal(requests[1].options.body.get('oid'), '8');
  assert.equal(requests[1].options.body.get('aid'), '9');
  assert.equal(requests[1].options.body.get('hash'), 'delete');
  assert.equal(bridge.snapshot().track.save, 'removed');
  await bridge.restoreTrack('-77_21');
  assert.equal(requests[2].options.body.get('hash'), 'restore');
  assert.equal(bridge.snapshot().track.save, 'saved');
});

test('only the current account and confirmed track identity can be removed or restored', async () => {
  const { ap, page, bridge, song } = setup();
  const calls = [];
  page.vkApi = { api: async (method, params) => {
    calls.push([method, params.owner_id, params.audio_id]);
    return { response: method === 'audio.delete' ? { audio_ids: ['8_10'] } : { owner_id: 8, id: 10 } };
  } };
  song.is_added = true;
  assert.equal(bridge.snapshot().track.save, 'saved_readonly');
  await bridge.removeTrack('-77_21');
  ap.getCurrentAudio = () => mySong(10);
  await bridge.removeTrack('8_9');
  await bridge.restoreTrack('8_10');
  assert.deepEqual(calls, []);
  const pending = bridge.removeTrack('8_10');
  assert.equal(bridge.snapshot().track.save, 'removing');
  await Promise.all([pending, bridge.removeTrack('8_10')]);
  assert.equal(bridge.snapshot().track.save, 'removed');
  await bridge.removeTrack('8_10');
  await bridge.restoreTrack('8_10');
  assert.equal(bridge.snapshot().track.save, 'saved');
  assert.deepEqual(calls, [['audio.delete', 8, 10], ['audio.restore', 8, 10]]);
});

test('VK errors do not claim a successful deletion or restore', async () => {
  const { ap, page, bridge } = setup();
  ap.getCurrentAudio = () => mySong(10);
  page.vkApi = { api: async () => ({ response: { audio_ids: ['8_11'] } }) };
  await bridge.removeTrack('8_10');
  assert.equal(bridge.snapshot().track.save, 'remove_failed');
  page.vkApi.api = async () => ({ response: 1 });
  await bridge.removeTrack('8_10');
  assert.equal(bridge.snapshot().track.save, 'removed');
  page.vkApi.api = async () => ({ response: { owner_id: 7, id: 10 } });
  await bridge.restoreTrack('8_10');
  assert.equal(bridge.snapshot().track.save, 'restore_failed');
});

test('repeat cycles through playlist, single track, off and reflects external changes', async () => {
  const { ap, bridge } = setup();
  let state = 'none';
  ap.setRepeatState = mode => { state = mode; };
  ap.isRepeatCurrentAudio = () => state === 'audio';
  ap.isRepeatAll = () => state === 'queue';
  assert.equal(bridge.snapshot().repeat, 'none');
  for (const expected of ['queue', 'audio', 'none']) {
    assert.equal(await bridge.command('repeat'), true);
    assert.equal(state, expected);
    assert.equal(bridge.snapshot().repeat, expected);
  }
  state = 'audio';
  assert.equal(bridge.snapshot().repeat, 'audio');
});

test('shuffle drives the VK queue and respects its actual order', async () => {
  const { ap, song, bridge } = setup();
  const list = [mySong(1), song, mySong(2)];
  const order = { shuffled: false, list: [] };
  ap.getCurrentPlaylist = () => ({ getAudiosList: () => list });
  ap.getPlaylistQueue = () => order;
  ap.toggleShuffle = enabled => { order.shuffled = enabled; order.list = ['8_2', song, '8_1']; };
  assert.equal(bridge.snapshot().shuffled, false);
  await bridge.command('shuffle');
  assert.equal(bridge.snapshot().shuffled, true);
  assert.deepEqual(Array.from(bridge.queue().tracks, t => t.id), ['8_2', '-77_21', '8_1']);
  order.list = [song];
  assert.equal(bridge.queue().playlist_order, true);
  assert.equal(bridge.queue().tracks.length, 3);
  await bridge.command('shuffle');
  assert.equal(bridge.snapshot().shuffled, false);
  assert.equal(bridge.queue().tracks[0].id, '8_1');
});

test('a restored VK queue with an unset flag still supports shuffle', async () => {
  const { ap, bridge } = setup();
  const queue = { toggleShuffle(enabled) { this.shuffled = Number(enabled); } };
  ap.getPlaylistQueue = () => queue;
  assert.equal(bridge.snapshot().shuffled, false);
  assert.equal(await bridge.command('shuffle'), true);
  assert.equal(bridge.snapshot().shuffled, true);
  assert.equal(await bridge.command('shuffle'), true);
  assert.equal(bridge.snapshot().shuffled, false);
});

test('failed VK replies allow retry and saved tracks cannot be added twice', async () => {
  const { ap, page, bridge } = setup();
  ap.getCurrentAudio = () => ({ owner_id: 3, id: 10, title: 'Song' });
  page.vkApi = { api: async () => ({ error: { code: 1 } }) };
  await bridge.saveTrack('3_10');
  assert.equal(bridge.snapshot().track.save, 'failed');
  page.vkApi.api = async () => ({ response: { items: [{ new_audio_id: 9, new_owner_id: 8 }] } });
  await bridge.saveTrack('3_10');
  assert.equal(bridge.snapshot().track.save, 'saved');
  ap.getCurrentAudio = () => [9, 8, '', 'Song', 'Artist', 120];
  assert.equal(bridge.snapshot().track.save, 'saved');
});
