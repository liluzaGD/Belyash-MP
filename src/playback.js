(() => {
  if (self !== top || !['vk.com', 'm.vk.com', 'www.vk.com', 'vk.ru', 'm.vk.ru', 'www.vk.ru'].includes(location.hostname)) return;

  // VK exposes the active player through ap or audio. Newer builds can keep its
  // media element off the page. These field names are also used by VKify's player bridge.
  const field = (object, name) => {
    if (!object) return undefined;
    const descriptors = Object.getOwnPropertyDescriptors(object);
    const key = Object.keys(descriptors).find(key => new RegExp(`^__private_\\d+_{1,3}${name}$`).test(key));
    return descriptors[name]?.value ?? descriptors[`_${name}`]?.value ?? descriptors[key]?.value;
  };
  const player = () => [window.ap, window.audio].find(value => typeof value?.getCurrentAudio === 'function');
  const mediaFor = current => {
    const engine = field(current, 'corePlayer') ?? field(current, 'impl');
    const element = field(field(engine, 'currentNode'), 'element') ?? field(field(engine, 'currentAudioEl'), 'audioElement');
    if (element instanceof HTMLMediaElement) return element;
    if (!navigator.mediaSession?.metadata) return undefined;
    return [...document.querySelectorAll('audio')].find(audio => !audio.ended && (!audio.paused || audio.currentTime > 0));
  };
  const bounded = (input, length) => typeof input === 'string' ? input.trim().slice(0, length) : '';
  const trackLabel = input => bounded(input, 400).replace(/&(amp|quot|apos|lt|gt|nbsp|#\d+|#[xX][\da-fA-F]+);/g, (original, key) => {
    if (!key.startsWith('#')) return ({ amp: '&', quot: '"', apos: "'", lt: '<', gt: '>', nbsp: ' ' })[key];
    const code = Number('0' + key.slice(1));
    if (code < 32 || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) return original;
    return String.fromCodePoint(code);
  });
  const number = (input, fallback = 0) => Number.isFinite(input) ? Math.max(input, 0) : fallback;
  const saved = new Map();
  // An added song gets a new identity in the listener's library. Only that
  // copy can be removed or restored, even when playing a public playlist.
  const copies = new Map();
  // VK assigns a separate ID to a saved copy. release_audio_id references
  // the exact album recording, even when two editions share title and artist.
  let recordings;
  let indexing;
  const musicId = /^-?[1-9]\d{0,14}_[1-9]\d{0,14}$/;
  const accountKey = id => String(window.vk?.id) + ':' + id;
  const invoke = (object, method) => {
    try { return object?.[method]?.(); } catch { return undefined; }
  };

  function audioRecord(input) {
    const raw = input?.audio ?? input;
    if (!raw) return null;
    const tuple = Array.isArray(raw);
    const fullId = raw.fullId ?? raw.full_id ?? `${tuple ? raw[1] : raw.owner_id ?? raw.ownerId}_${tuple ? raw[0] : raw.id ?? raw.audioId}`;
    if (typeof fullId !== 'string' || !musicId.test(fullId)) return null;
    const [ownerId, audioId] = fullId.split('_');
    const hashes = bounded(tuple ? raw[13] : '', 2048).split('/');
    return {
      id: fullId, ownerId, audioId,
      title: trackLabel(tuple ? raw[3] : raw.title),
      artist: trackLabel(tuple ? raw[4] : (raw.artist ?? raw.performer)),
      duration: number(Number(tuple ? raw[5] : raw.duration)),
      hasAlbum: !!(tuple ? raw[19] : raw.album),
      trackCode: bounded(tuple ? raw[20] : raw.track_code, 1024),
      accessKey: bounded(tuple ? raw[24] : raw.access_key, 512),
      addHash: hashes[0],
      deleteHash: hashes[3],
      restoreHash: hashes[6],
      alreadySaved: ownerId === String(window.vk?.id) || raw.is_added === true,
    };
  }

  function libraryCopy(track) {
    if (!track) return;
    return copies.get(accountKey(track.id)) ??
      (sameAccount(recordings) ? recordings.byRelease.get(track.id) : undefined);
  }

  function saveState(track) {
    if (!track) return 'unavailable';
    const linked = libraryCopy(track);
    const state = saved.get(accountKey(linked?.id ?? track.id)) ?? saved.get(accountKey(track.id));
    if (state && state !== 'saved') return state;
    if (linked === null) return 'saved_readonly';
    if (linked || state === 'saved' || track.alreadySaved) {
      const copy = linked ?? track;
      return copy.ownerId === String(window.vk?.id) &&
        (copy.deleteHash || typeof window.vkApi?.api === 'function') ? 'saved' : 'saved_readonly';
    }
    if (track.hasAlbum && sameAccount(indexing)) return 'unavailable';
    return track.addHash || typeof window.vkApi?.api === 'function' ? 'ready' : 'unavailable';
  }

  function libraryStatus(track, copy, state) {
    saved.set(accountKey(track.id), state);
    if (copy) {
      for (const [key, linked] of copies) {
        if (linked.id === copy.id && key.startsWith(copy.ownerId + ':')) saved.set(key, state);
      }
      saved.set(accountKey(copy.id), state);
      copies.set(accountKey(track.id), copy);
      copies.set(accountKey(copy.id), copy);
      if (state === 'saved' && sameAccount(librarySession) && librarySession.album?.label.album &&
          librarySession.rows.some(row => row.label.id === track.id)) {
        const album = librarySession.album;
        (album.mine ??= new Set()).add(copy.id);
        album.label.my_tracks = true;
      }
    }
  }

  async function saveTrack(id, track = audioRecord(invoke(player(), 'getCurrentAudio'))) {
    if (!track || track.id !== id || !['ready', 'failed'].includes(saveState(track))) return;
    const viewer = String(window.vk?.id);
    if (!/^[1-9]\d{0,14}$/.test(viewer)) return;
    libraryStatus(track, null, 'saving');
    let copy = null;
    try {
      if (track.addHash) {
        const body = new URLSearchParams({ al: '1', audio_id: track.audioId, audio_owner_id: track.ownerId,
          hash: track.addHash, track_code: track.trackCode, group_id: '0', from: 'my' });
        const result = await fetch('/al_audio.php?act=add', {
          method: 'POST', body, mode: 'same-origin', signal: AbortSignal.timeout(12000),
          headers: { 'X-Requested-With': 'XMLHttpRequest' },
        });
        if (result.ok) {
          const { payload } = JSON.parse((await result.text()).trim().replace(/^<!--\s*/, ''));
          if (String(payload?.[0]) === '0') copy = audioRecord(payload?.[1]?.[0]);
        }
      } else if (typeof window.vkApi?.api === 'function') {
        const result = await window.vkApi.api('audio.add', { audio_id: Number(track.audioId), owner_id: Number(track.ownerId),
          access_key: track.accessKey, track_code: track.trackCode });
        const response = result?.response ?? result;
        if (!result?.error && Number.isSafeInteger(response)) {
          copy = audioRecord({ owner_id: viewer, id: response });
        } else if (!result?.error && response?.items?.length === 1 && !response.errors?.length && !response.errors_count) {
          const item = response.items[0];
          copy = audioRecord({ owner_id: item?.new_owner_id, id: item?.new_audio_id });
        }
      }
    } catch { /* Leave the retry available if VK did not confirm the mutation. */ }
    if (String(window.vk?.id) !== viewer) return;
    if (copy?.ownerId !== viewer) copy = null;
    libraryStatus(track, copy, copy ? 'saved' : 'failed');
    if (copy) expanded = null;
  }

  async function changeLibrary(id, restore, track = audioRecord(invoke(player(), 'getCurrentAudio'))) {
    if (!track || track.id !== id) return;
    const allowed = restore ? ['removed', 'restore_failed'] : ['saved', 'remove_failed'];
    if (!allowed.includes(saveState(track))) return;
    const viewer = String(window.vk?.id);
    const copy = libraryCopy(track) ?? track;
    if (copy.ownerId !== viewer || !/^[1-9]\d{0,14}$/.test(viewer)) return;
    libraryStatus(track, copy, restore ? 'restoring' : 'removing');
    let confirmed = false;
    try {
      const hash = restore ? copy.restoreHash : copy.deleteHash;
      if (hash) {
        const act = restore ? 'restore_audio' : 'delete_audio';
        const body = new URLSearchParams({ act, al: '1', aid: copy.audioId, oid: viewer, hash, track_code: copy.trackCode });
        if (!restore) body.set('restore', '1');
        const result = await fetch('/al_audio.php?act=' + act, {
          method: 'POST', mode: 'same-origin', body, signal: AbortSignal.timeout(12000),
          headers: { 'X-Requested-With': 'XMLHttpRequest' },
        });
        if (result.ok) {
          const { payload } = JSON.parse((await result.text()).trim().replace(/^<!--\s*/, ''));
          confirmed = String(payload?.[0]) === '0' && Array.isArray(payload?.[1]) && payload[1][0] !== false;
        }
      } else if (typeof window.vkApi?.api === 'function') {
        const params = { owner_id: Number(viewer), audio_id: Number(copy.audioId) };
        if (!restore && copy.accessKey) params.access_key = copy.accessKey;
        const result = await window.vkApi.api(restore ? 'audio.restore' : 'audio.delete', params);
        const response = result?.response ?? result;
        confirmed = !result?.error && (restore ? audioRecord(response)?.id === copy.id :
          response === 1 || (Array.isArray(response?.audio_ids) && response.audio_ids.includes(copy.id)));
      }
    } catch { /* Do not repeat a mutation without another explicit click. */ }
    if (String(window.vk?.id) !== viewer) return;
    const canRestore = copy.restoreHash || typeof window.vkApi?.api === 'function';
    const removed = canRestore ? 'removed' : (track.addHash ? 'ready' : 'removed_readonly');
    libraryStatus(track, copy, confirmed ? (restore ? 'saved' : removed) : (restore ? 'restore_failed' : 'remove_failed'));
    if (confirmed) expanded = null;
  }

  // Only keep display metadata in memory. A restored player can initially
  // expose just one song while the full playlist is still being prepared.
  let expanded = null;
  let visibleQueue;
  let retryUntil = 0;
  // Artist IDs can be wider than a JS integer. Keep the exact IDs and credited names.
  const validArtistId = id => (typeof id === 'string' || Number.isSafeInteger(id)) &&
    /^[1-9]\d{0,24}$/.test(String(id));
  function credits(input) {
    const raw = input?.audio ?? input;
    const main = raw?.[17] ?? raw?.main_artists ?? raw?.mainArtists;
    const guests = raw?.[18] ?? raw?.featured_artists ?? raw?.featArtists;
    const names = new Map();
    for (const list of [main, guests]) {
      if (!Array.isArray(list)) continue;
      for (const artist of list) {
        const name = trackLabel(artist?.name);
        if (name && validArtistId(artist.id)) names.set(String(artist.id),name);
      }
    }
    return names.size ? {credits:Array.from(names, ([id,name])=>({id,name}))} : {};
  }

  const queueTrack = item => {
    const track = audioRecord(item);
    if (!track?.title) return null;
    const { id, title, artist, duration } = track;
    return { id, title, artist, duration, ...credits(item) };
  };
  const hasTrack = (tracks, id) => tracks.some(track => track.id === id);

  function shuffleState(current) {
    const queue = invoke(current, 'getPlaylistQueue');
    const playlist = invoke(current, 'getCurrentPlaylist');
    const state = queue?.shuffled ?? invoke(playlist, 'isShuffled') ?? current?._isShuffle ?? current?._shuffle;
    // VK's restored queue has an unset flag until shuffle is first switched on.
    return state === true || state === 1 || state === '1';
  }

  function shuffleController(current) {
    if (typeof current?.toggleShuffle === 'function') return current;
    const queue = invoke(current, 'getPlaylistQueue');
    return typeof queue?.toggleShuffle === 'function' ? queue : null;
  }

  function repeatState(current) {
    const one = invoke(current, 'isRepeatCurrentAudio') ?? current?._repeatCurrent;
    const all = invoke(current, 'isRepeatAll') ?? current?._repeatAll;
    if (one === true) return 'audio';
    if (all === true) return 'queue';
    return one === false && all === false ? 'none' : null;
  }

  // Use VK's actual shuffled order. Some entries are just IDs until a
  // section loads, so retain the library list if the order is incomplete.
  function playbackOrder(current, tracks) {
    const order = invoke(current, 'getPlaylistQueue')?.list;
    if (!Array.isArray(order) || order.length < tracks.length) return tracks;
    const byId = new Map(tracks.map(track => [track.id, track]));
    const ordered = [];
    for (const item of order) {
      const id = typeof item === 'string' ? item : audioRecord(item)?.id;
      if (byId.has(id)) {
        ordered.push(byId.get(id));
        byId.delete(id);
      }
    }
    return ordered.length === tracks.length ? ordered : tracks;
  }

  function localTracks(playlist, data, active) {
    const lists = Array.isArray(playlist) ? [playlist] : [
      invoke(playlist, 'getAudiosList'), invoke(playlist, 'getAudios'), invoke(playlist, 'getList'), data,
      data?.audios, data?.list, data?.items, data?.tracks,
      playlist?.audios, playlist?.list, playlist?.items, playlist?.tracks,
      field(playlist, 'audios'), field(playlist, 'list'), field(playlist, 'items'),
    ];
    let best = [];
    for (const list of new Set(lists)) {
      if (!Array.isArray(list) || list.length <= best.length) continue;
      const tracks = list.map(queueTrack).filter(Boolean);
      if (tracks.length > best.length && (!active || hasTrack(tracks, active.id))) best = tracks;
    }
    return best;
  }

  async function audioPayload(action, body, signal = AbortSignal.timeout(12000)) {
    const response = await fetch('/al_audio.php?act=' + action, {
      method:'POST', mode:'same-origin', body, signal,
      headers:{'X-Requested-With':'XMLHttpRequest'},
    });
    if (!response.ok) throw new Error('section unavailable');
    const bytes = await response.arrayBuffer();
    const encoding = response.headers.get('content-type')?.match(/charset=([\w-]+)/i)?.[1] || 'utf-8';
    const {payload} = JSON.parse(new TextDecoder(encoding).decode(bytes).trim().replace(/^<!--\s*/, ''));
    if (String(payload?.[0]) !== '0') throw new Error('audio request refused');
    return payload;
  }

  async function sectionPage(source, offset) {
    const body = new URLSearchParams({
      al: '1', claim: '0', from_id: source.viewer, owner_id: source.owner,
      type: 'playlist', playlist_id: source.id, access_hash: source.access,
      is_loading_all: '1', is_preload: '0', offset: String(offset),
    });
    const payload = await audioPayload('load_section', body);
    const page = payload?.[1]?.[0];
    if (!Array.isArray(page?.list)) throw new Error('missing playlist');
    return { items: page.list, total: Number(page.totalCount ?? page.count), more: !!Number(page.hasMore) };
  }

  async function apiPage(source, offset) {
    const params = { owner_id: Number(source.owner), offset, count: 500 };
    if (source.id !== '-1') params.album_id = Number(source.id);
    const result = await window.vkApi.api('audio.get', params);
    const page = result?.response ?? result;
    if (!Array.isArray(page?.items)) throw new Error('missing tracks');
    return { items: page.items, total: Number(page.count), more: false };
  }

  async function expandQueue(source, cache) {
    try {
      for (const read of [sectionPage, apiPage]) {
        if (read === apiPage && typeof window.vkApi?.api !== 'function') continue;
        const tracks = [];
        const rawRows = [];
        const seen = new Set();
        let offset = 0;
        try {
          while (cache === expanded && offset < 50000 && Date.now() < cache.deadline) {
            const page = await read(source, offset);
            if (cache !== expanded || String(window.vk?.id) !== source.viewer) return;
            const previous = tracks.length;
            for (const item of page.items) {
              const track = queueTrack(item);
              if (!track || seen.has(track.id)) continue;
              seen.add(track.id);
              tracks.push(track);
              if (Array.isArray(item)) rawRows.push({label:track, raw:item});
            }
            if (tracks.length === previous) break;
            offset += page.items.length;
            if (tracks.length >= cache.tracks.length) {
              cache.tracks = tracks;
              cache.rawRows = rawRows;
            }
            if (!page.more && !(offset < page.total)) {
              if (hasTrack(tracks, source.active)) {
                cache.tracks = tracks;
                cache.rawRows = rawRows;
                cache.complete = tracks.length >= (page.total || offset);
                return;
              }
              break;
            }
          }
        } catch { /* Keep any usable pages and try the other VK reader. */ }
      }
    } finally {
      cache.loading = false;
      cache.expires = Date.now() + (cache.complete ? 60000 : 10000);
    }
  }

  function queue(opening = true) {
    const current = player();
    const record = invoke(current, 'getCurrentAudio');
    const active = audioRecord(record);
    const playlist = invoke(current, 'getCurrentPlaylist') ?? field(current, 'currentPlaylist');
    const data = Array.isArray(playlist) ? null : field(playlist, 'data') ?? playlist;
    let title = bounded(data?.title ?? data?.name ?? playlist?.title ?? invoke(playlist, 'getTitle'), 150);
    let tracks = localTracks(playlist, data, active);
    const viewer = String(window.vk?.id);
    const owner = String(data?.ownerId ?? data?.owner_id ?? playlist?.ownerId ?? '');
    const id = String(data?.id ?? data?.playlistId ?? playlist?.id ?? '');
    const total = Number(data?.totalCount ?? data?.count);
    const library = (owner === viewer && id === '-1') ||
      /^(мои треки|моя музыка|мои аудиозаписи|все мои треки|my (music|tracks|audio))$/i.test(title) ||
      (!title && !/^[1-9]\d*$/.test(id) && active?.ownerId === viewer && tracks.length <= 1);
    const namedList = /^-?[1-9]\d{0,14}$/.test(owner) && /^[1-9]\d{0,14}$/.test(id);
    let partial = tracks.length <= 1 || total > tracks.length || !!Number(data?.hasMore);
    let loading = false;
    if (opening) retryUntil = Date.now() + 5000;
    if (active && /^[1-9]\d{0,14}$/.test(viewer) && (library || (namedList && partial))) {
      const source = {
        viewer, owner: library ? viewer : owner, id: library ? '-1' : id,
        access: library ? '' : bounded(data?.accessHash ?? playlist?.accessHash, 512),
        active: active.id,
      };
      if (library && !title) title = 'Мои треки';
      const key = [viewer, source.owner, source.id].join(':');
      if (expanded?.key !== key || Date.now() >= expanded.expires ||
          (opening && !expanded.loading && (!expanded.complete || !hasTrack(expanded.tracks, active.id)))) {
        expanded = { key, tracks: [], loading: true, complete: false, deadline: Date.now() + 45000, expires: Date.now() + 60000 };
        void expandQueue(source, expanded);
      }
      loading = expanded.loading && Date.now() < expanded.deadline;
      if (expanded.tracks.length >= tracks.length && hasTrack(expanded.tracks, active.id)) {
        tracks = expanded.tracks;
        partial = !expanded.complete;
      }
    }
    if (tracks.length <= 1 && partial && active) {
      const previous = queueTrack(invoke(current, 'getPrevAudio') ?? invoke(current, 'getPreviousAudio'));
      const next = queueTrack(invoke(current, 'getNextAudio'));
      tracks = [previous, queueTrack(record), next].filter((track, i, all) =>
        track && (i === 1 || track.id !== active.id) && (i !== 2 || track.id !== all[0]?.id));
      loading ||= Date.now() < retryUntil;
    }
    const shuffled = shuffleState(current) === true;
    const ordered = shuffled ? playbackOrder(current, tracks) : tracks;
    visibleQueue = { viewer, current, active:active?.id, ordered, playlist, title,
      extra: tracks === expanded?.tracks && expanded.rawRows?.length === tracks.length ? expanded.rawRows : null };
    return {
      title, loading,
      current: active?.id ?? null,
      tracks: ordered,
      partial,
      shuffled,
      playlist_order: shuffled && ordered === tracks,
    };
  }

  async function playQueue(index, id, expected) {
    const q = visibleQueue;
    const current = player();
    if (!current || !sameAccount(q) || q.current !== current || q.active !== expected ||
        q.ordered[index]?.id !== id || audioRecord(invoke(current, 'getCurrentAudio'))?.id !== expected) return false;
    if (expected === id) return command('toggle');
    const playlist = invoke(current, 'getCurrentPlaylist') ?? field(current, 'currentPlaylist');
    if (playlist !== q.playlist && !Array.isArray(playlist)) return false;
    if (q.extra && !hasTrack(localTracks(playlist, field(playlist, 'data'), null), id)) {
      const session = { serial:0, viewer:q.viewer, title:q.title, rows:q.extra };
      return playRows(session, 0, q.extra.findIndex(row=>row.label.id === id), id);
    }
    try {
      if (typeof current.playAudioItem === 'function') {
        await current.playAudioItem({audio:id, playlist, context:'audio_playlist'});
      } else {
        await current.play(id, playlist, 'audio_playlist');
      }
      return true;
    } catch { return false; }
  }

  let restoredViewer;
  function snapshot() {
    const current = player();
    const media = mediaFor(current);
    const record = current?.getCurrentAudio();
    const tuple = Array.isArray(record) ? record : null;
    const audio = audioRecord(record);
    // A public album track can be restored by VK before any list is opened.
    const viewer = String(window.vk?.id);
    if (tuple?.[19] && audio && audio.ownerId !== viewer && validNumber(viewer) &&
        window.vkApi?.api && restoredViewer !== viewer) {
      restoredViewer = viewer;
      void matchRecordings({viewer,rows:[{raw:tuple}]});
    }
    const meta = navigator.mediaSession?.metadata;
    const title = audio?.title || trackLabel(tuple?.[3] || meta?.title);
    const artist = audio?.artist || trackLabel(tuple?.[4] || meta?.artist);
    const artwork = bounded(tuple?.[14], 4096).split(',').map(value => value.trim()).filter(Boolean).at(-1);
    const cover = bounded(artwork || meta?.artwork?.at(-1)?.src, 4096) || null;
    const level = current?.getVolume?.();
    const volume = media?.muted ? 0 : (Number.isFinite(level) ? Math.max(0, Math.min(1, level)) : (media?.volume ?? null));
    return {
      signed_in: validNumber(viewer),
      track: title ? { id: audio?.id ?? null, title, artist, ...credits(record), cover, library_id:libraryCopy(audio)?.id, save: saveState(audio) } : null,
      playing: media ? !media.paused && !media.ended : current?._isPlaying === true || navigator.mediaSession?.playbackState === 'playing',
      position: number(media?.currentTime),
      duration: number(media?.duration, number(tuple?.[5])),
      volume,
      can_seek: !!media && Number.isFinite(media.duration) && media.duration > 0,
      can_skip: !!title && typeof current?.playNext === 'function' && typeof current?.playPrev === 'function',
      can_toggle: !!title && (!!media || (typeof current?.play === 'function' && typeof current?.pause === 'function')),
      shuffled: title && shuffleController(current) ? shuffleState(current) : null,
      repeat: title && typeof current?.setRepeatState === 'function' ? repeatState(current) : null,
    };
  }

  async function command(action, value) {
    try {
      const current = player();
      if (action === 'shuffle') {
        const controller = shuffleController(current);
        if (!controller) return false;
        await controller.toggleShuffle(!shuffleState(current));
        return true;
      }
      if (action === 'repeat' && typeof current?.setRepeatState === 'function') {
        const next = { none: 'queue', queue: 'audio', audio: 'none' }[repeatState(current)];
        if (!next) return false;
        await current.setRepeatState(next);
        return true;
      }
      const media = mediaFor(current);
      if (action === 'toggle' && (current || media)) {
        const playing = media ? !media.paused && !media.ended : current._isPlaying;
        if (playing && current?.pause) await current.pause();
        else if (playing && media) media.pause();
        else if (!playing && current?.play) await current.play();
        else if (media) await media.play();
        else return false;
        return true;
      }
      if (action === 'previous' && current?.playPrev) { await current.playPrev(); return true; }
      if (action === 'next' && current?.playNext) { await current.playNext(); return true; }
      if (!Number.isFinite(value)) return false;
      const fraction = Math.max(0, Math.min(1, value));
      if (action === 'seek' && media && Number.isFinite(media.duration)) {
        media.currentTime = fraction * media.duration;
        return true;
      }
      if (action === 'volume' && (current?.setVolume || media)) {
        if (current?.setVolume) current.setVolume(fraction);
        if (media) { media.volume = fraction; media.muted = fraction === 0; }
        return true;
      }
    } catch { /* VK may swap players while the catalog is loading. */ }
    return false;
  }

  // Keep the playable tuples inside VK. Only display data crosses into GPUI.
  let searchSession;
  // Track links can be followed at any depth. Keep each parent playable until Back.
  const details = new Map();
  const searchFor = serial => searchSession?.serial === serial ? searchSession : details.get(serial);
  const currentDetail = s => details.get(s.serial) === s && sameAccount(s);

  function appendRows(rows, seen, list, limit = Infinity) {
    for (const raw of list) {
      if (rows.length >= limit) break;
      const track = queueTrack(raw);
      if (!track || !Array.isArray(raw) || seen.has(track.id)) continue;
      seen.add(track.id);
      const cover = bounded(raw[14], 4096).split(',').map(url => url.trim()).find(url => url.startsWith('https://'));
      rows.push({ label: { ...track, cover: cover || null }, raw });
    }
  }

  function searchRows(payload, section = 'search') {
    const data = payload?.[1]?.[1] ?? payload?.[1]?.[0];
    const lists = data?.playlists ?? (data?.playlist ? [data.playlist] : data?.list ? [data] : null);
    if (!Array.isArray(lists)) throw new Error('unknown catalog');
    const rows = [];
    const seen = new Set();
    for (const list of lists) {
      if (!Array.isArray(list?.list)) continue;
      if (section === 'general' && String(list.id) === '-1') continue;
      appendRows(rows, seen, list.list, section === 'search' ? 100 : 1000);
    }
    return rows;
  }

  async function catalogSection(viewer, section, signal, query) {
    const body = new URLSearchParams({ act: 'section', al: '1', claim: '0',
      is_layer: '0', owner_id: viewer, section });
    if (query) body.set('q', query);
    const payload = await audioPayload('section', body, signal);
    if (section === 'all') return payload[1][1].playlists;
    return searchRows(payload, section);
  }

  function artistInfo(viewer, artist) {
    const title = trackLabel(artist?.name);
    if (!title || !validArtistId(artist.id)) return null;
    const artistId = String(artist.id);
    const photos = Array.isArray(artist.photo) ? artist.photo : [];
    const photo = photos.find(p => p.width >= 135) ?? photos.at(-1);
    return {viewer, artistId, label:{
      id:'artist:' + artistId, title, is_artist:true, duration:0,
      artist:artist.domain ? '@' + trackLabel(artist.domain) : 'Исполнитель',
      cover:bounded(photo?.url, 2048) || null,
    }};
  }

  async function searchCollections(session, query, pageNumber) {
    const albums = session.kind === 'albums';
    const count = 50;
    const offset = pageNumber * count;
    const artists = session.kind === 'artists';
    const data = artists ? await audioMethod('searchArtists', {q:query, count, offset})
      : await audioMethod(albums ? 'searchAlbums' : 'searchPlaylists', {q:query, count, offset, extended:1});
    if (!Array.isArray(data.items)) throw new Error('invalid search response');
    session.more = data.items.length > 0 && offset + data.items.length < Number(data.count);
    if (artists) {
      const seen = new Set();
      for (const artist of data.items) {
        const item = artistInfo(session.viewer,artist);
        if (!item || seen.has(item.artistId)) continue;
        seen.add(item.artistId);
        session.rows.push(item);
      }
      return;
    }
    const owners = new Map();
    for (const profile of data.profiles ?? [])
      owners.set(String(profile.id), [profile.first_name,profile.last_name].filter(Boolean).join(' '));
    for (const group of data.groups ?? []) owners.set(String(-group.id), group.name);
    appendCollections(session.viewer, session.rows, data.items, albums, owners);
  }

  function collectionByline(label, source, author, note) {
    const names = credits(source).credits;
    if (names?.length) {
      label.credits = names;
      label.credit_note = note;
    }
    label.artist = [author, note].filter(Boolean).join(' · ');
  }

  function appendCollections(viewer, rows, sources, albums, owners = new Map()) {
    const seen = new Set(rows.map(item => item.label.id));
    for (const source of sources) {
      const item = albumInfo(viewer, source, albums);
      if (!item || seen.has(item.label.id) || !validNumber(item.id) ||
          !/^-?[1-9]\d{0,14}$/.test(item.owner)) continue;
      seen.add(item.label.id);
      const artists = source.main_artists?.map(artist => artist.name).filter(Boolean).join(', ');
      const author = trackLabel(artists || owners.get(item.owner));
      const year = item.label.album && validNumber(source.year) ? source.year : null;
      collectionByline(item.label, source, author, [year,item.label.artist].filter(Boolean).join(' · '));
      // Library deletion belongs in the library. Search can only follow
      // a public original or show that the viewer already has it.
      item.label.editable = false;
      item.label.removable = false;
      const saved = !!item.copyId || item.owner === viewer || !!source.is_following;
      item.label.restricted = !saved && source.permissions?.follow === false;
      item.label.followable = !saved && !item.label.restricted;
      rows.push(item);
    }
  }

  // Keep the artist catalog's order, but use VK's native player data for playback.
  async function artistSongs(session, popular) {
    const ids = [...new Set(popular?.audios_ids?.filter(id => musicId.test(id)) ?? [])];
    if (!ids.length) return;
    const body = new URLSearchParams({act:'reload_audios', al:'1', audio_ids:ids.join(',')});
    const payload = await audioPayload('reload_audios',body);
    const list = payload[1]?.[0];
    if (!Array.isArray(list)) throw new Error('invalid artist tracks');
    const byId = new Map(list.map(raw => [audioRecord(raw)?.id, raw]));
    appendRows(session.rows, new Set(), ids.map(id => byId.get(id)));
    if (!session.rows.length) throw new Error('unavailable artist tracks');
    if (currentDetail(session)) await matchRecordings(session);
  }

  async function artistProfile(item) {
    const data = await apiMethod('catalog.getAudioArtist',
      {artist_id:item.artistId, need_blocks:1, extended:1});
    const info = data.artists?.find(a => String(a.id) === item.artistId);
    if (!info || !sameAccount(item)) throw new Error('different artist');
    const profile = artistInfo(item.viewer, info);
    if (profile) Object.assign(item.label, profile.label);
    item.label.followed = info.is_followed === true || info.is_followed === 1;
    item.label.followable = !item.label.followed && (info.can_follow === true || info.can_follow === 1);
    return data;
  }

  // The catalog also includes guest appearances. Resolve only the IDs in the selected block,
  // preserving its ordering independently of the order of the expanded objects.
  function blockItems(items, ids) {
    const byId = new Map((items ?? []).map(item => [item.owner_id + '_' + item.id, item]));
    return (ids ?? []).map(key => byId.get(key)).filter(Boolean);
  }

  async function readArtist(session, item) {
    const data = await artistProfile(item);
    if (!currentDetail(session)) return;
    session.title = item.label.title + ' · Популярное';
    const catalog = data.catalog;
    const section = catalog?.sections?.find(s => s.id === catalog.default_section) ?? catalog?.sections?.[0];
    if (!Array.isArray(section?.blocks)) throw new Error('no artist catalog');
    const popular = section.blocks.find(b => b.data_type === 'music_audios' && b.audios_ids?.length);
    await Promise.all([
      artistSongs(session, popular).catch(() => {session.songsFailed = true;}),
      artistReleases(session, item, data, section.blocks),
    ]);
  }

  async function artistReleases(session, item, data, blocks) {
    const releases = blocks.find(b => b.data_type === 'music_playlists' &&
      blockItems(data.playlists, b.playlists_ids).some(isRelease));
    function isRelease(album) {
      return album.main_artists?.some(artist => String(artist.id) === item.artistId);
    }
    if (!releases) return;
    const seen = new Set();
    let page = data, block = releases;
    while (currentDetail(session)) {
      const albums = blockItems(page.playlists, block.playlists_ids).filter(isRelease);
      appendCollections(session.viewer, session.releases, albums, true);
      const cursor = block.next_from;
      if (!cursor) return;
      if (seen.has(cursor) || seen.size >= 20) { session.partial = true; return; }
      seen.add(cursor);
      try {
        page = await apiMethod('catalog.getBlockItems',
          {block_id:releases.id, start_from:cursor, count:100, extended:1});
        block = page.block;
        if (!Array.isArray(block?.playlists_ids)) throw new Error('no albums');
      } catch { session.partial = true; return; }
    }
  }

  async function search(serial, query, kind = 'tracks', pageNumber = 0) {
    searchSession?.abort.abort();
    details.clear();
    const viewer = String(window.vk?.id);
    const session = { serial, viewer, kind, state: 'loading', rows: [], abort: new AbortController() };
    searchSession = session;
    if (!/^[1-9]\d{0,14}$/.test(viewer)) { session.state = 'login'; return; }
    query = bounded(query, 512);
    if (!query) { session.state = 'ready'; return; }
    try {
      if (kind === 'tracks') {
        session.rows = await catalogSection(viewer, 'search',
          AbortSignal.any([session.abort.signal, AbortSignal.timeout(15000)]), query);
        if (session === searchSession) await matchRecordings(session);
      } else if (['albums','playlists','artists'].includes(kind) && Number.isSafeInteger(pageNumber) && pageNumber >= 0) {
        await searchCollections(session, query, pageNumber);
      } else throw new Error('invalid search');
      session.state = 'ready';
    } catch { session.state = 'failed'; }
  }

  async function openSearch(serial, parent, index, id) {
    const results = searchFor(parent);
    const item = (results?.releases ?? results?.rows)?.[index];
    if (!sameAccount(results) || results.state !== 'ready' ||
        !['albums','playlists','artists','artist'].includes(results.kind) ||
        !sameAccount(item) || item.label.id !== id) return false;
    return openDetail(serial,results.viewer,item);
  }

  async function resolveLink(session, {id,artistId}) {
    const {viewer} = session;
    if (validArtistId(artistId)) {
      // The exact credit was selected. The profile supplies the name, avatar and follow state.
      return artistInfo(viewer,{id:artistId,name:'Исполнитель'});
    }
    const data = await audioMethod('getById',{audios:id,extended:1});
    const song = (data.items ?? data)?.find(s => audioRecord(s)?.id === id);
    if (!song || !currentDetail(session)) throw new Error('track unavailable');
    if (artistId === '') {
      // Some old queue entries only contain a performer string.
      const artist = credits(song).credits?.[0];
      if (artist) return artistInfo(viewer,artist);
      const name = trackLabel(song.artist);
      if (!name) return null;
      const results = await audioMethod('searchArtists',{q:name,offset:0,count:50});
      const exact = results.items?.filter(a => trackLabel(a?.name).toLowerCase() === name.toLowerCase());
      return exact?.length === 1 ? artistInfo(viewer,exact[0]) : null;
    }
    if (artistId !== null || !song.album) return null;
    const source = albumInfo(viewer,song.album,true);
    if (!source) return null;
    const response = await audioMethod('getPlaylistById',releaseParams(source));
    const album = response.playlist ?? response;
    if (String(album.owner_id) !== source.owner || String(album.id) !== source.id)
      throw new Error('different album');
    const items = [];
    appendCollections(viewer,items,[{...song.album,...album}],true);
    if (!items.length) return null;
    items[0].checked = true;
    session.recording = musicId.test(song.release_audio_id) ? song.release_audio_id : id;
    return items[0];
  }

  function openTrackLink(serial,id,artistId) {
    const viewer = String(window.vk?.id);
    const artistLink = validArtistId(artistId) && id === 'artist:' + artistId;
    if (!validNumber(viewer) || (!musicId.test(id) && !artistLink)) return false;
    return openDetail(serial,viewer,null,{id,artistId});
  }

  async function openDetail(serial,viewer,item,link) {
    const session = {serial,viewer,state:'loading',rows:[],partial:false};
    details.set(serial,session);
    try {
      if (link) item = await resolveLink(session,link);
      if (!currentDetail(session)) return false;
      if (!item) {session.missing = true; session.state = 'failed'; return false;}
      session.album = item;
      session.title = item.label.title;
      if (item.artistId) {
        session.kind = 'artist';
        session.releases = [];
        await readArtist(session, item);
      } else {
        await Promise.all([
          item.empty ? undefined : readSongs(session, item),
          item.checked ? undefined : checkSubscription(item).catch(() => { /* Recheck before adding if VK was unavailable. */ }),
        ]);
      }
      if (searchFor(serial) !== session || !sameAccount(session)) return false;
      if (!item.artistId) await matchRecordings(session);
      if (!currentDetail(session)) return false;
      if (session.recording) {
        const index = session.rows.findIndex(row => row.label.id === session.recording);
        if (index >= 0) session.focus = index;
      }
      session.state = 'ready';
      return true;
    } catch { session.state = 'failed'; return false; }
  }

  function searchResult(serial) {
    const session = searchFor(serial);
    if (!session || session.serial !== serial || session.viewer !== String(window.vk?.id)) return null;
    return { state:session.state, album:session.album?.label, partial:session.partial, more:session.more,
      missing:session.missing, focus:session.focus,
      releases:session.state === 'ready' ? session.releases?.map(rowLabel) : undefined,
      songs_failed:session.songsFailed,
      tracks:session.state === 'ready' ? session.rows.map(rowLabel) : [] };
  }

  async function playRows(session, serial, index, id) {
    const current = player();
    if (!current || !session || session.serial !== serial || session.viewer !== String(window.vk?.id) ||
        !session.rows[index]?.raw || session.rows[index].label.id !== id) return false;
    const sameQueue = session.playlist && session.playlist === invoke(current, 'getCurrentPlaylist');
    if (audioRecord(invoke(current, 'getCurrentAudio'))?.id === id &&
        (session === searchSession || session === librarySession || sameQueue)) return command('toggle');
    try {
      const context = session === searchSession ? 'audio_search' : 'audio_playlist';
      if (!session.playlist) {
        const playlist = current.getPlaylist('temp', Number(session.viewer), (Date.now() % 1000000000) + 1);
        playlist.mergeWith({ list: session.rows.map(row => row.raw), hasMore: false,
          title: session.title || 'Результаты поиска', totalCount: session.rows.length, context });
        session.playlist = playlist;
      }
      if (typeof current.playAudioItem === 'function') {
        await current.playAudioItem({ audio: id, playlist: session.playlist, context });
      } else {
        await current.play(id, session.playlist, context);
      }
      return true;
    } catch { return false; }
  }

  // Keep the session's raw VK objects and access keys inside the web view.
  let librarySession;
  let directory = new Map();
  const validNumber = value => /^[1-9]\d{0,14}$/.test(String(value));
  const sameAccount = session => session && session.viewer === String(window.vk?.id);
  const audioMethod = (method, params) => apiMethod('audio.' + method, params);
  async function apiMethod(method, params) {
    const reply = await window.vkApi.api(method, params);
    if (!reply || reply.error) throw new Error('VK error');
    return reply.response ?? reply;
  }

  async function indexRecordings(viewer, visit) {
    const index = { viewer, byRelease: new Map() };
    for (let offset = 0; offset < 50000;) {
      if (!sameAccount(index)) throw new Error('account changed');
      const page = await audioMethod('get', {owner_id: Number(viewer), offset, count:500});
      if (!Array.isArray(page.items) || !sameAccount(index)) throw new Error('no tracks');
      for (const song of page.items) {
        const copy = audioRecord(song);
        if (copy?.ownerId !== viewer) continue;
        const id = song.release_audio_id;
        if (typeof id === 'string' && musicId.test(id)) {
          // Multiple copies are saved, but choosing one to remove would be ambiguous.
          const previous = index.byRelease.get(id);
          index.byRelease.set(id, previous === undefined || previous?.id === copy.id ? copy : null);
        }
        visit?.(song, copy);
      }
      offset += page.items.length;
      if (offset >= page.count || !page.items.length || !Number.isFinite(page.count)) break;
    }
    recordings = index;
  }

  async function matchRecordings(session) {
    if (sameAccount(recordings) || !sameAccount(session) || !window.vkApi?.api ||
        !session.rows.some(row => row.raw?.[19] && String(row.raw[1]) !== session.viewer)) return;
    if (!sameAccount(indexing)) {
      const task = { viewer: session.viewer };
      indexing = task;
      task.done = indexRecordings(task.viewer).catch(() => {}).finally(() => {
        if (indexing === task) indexing = null;
      });
    }
    await indexing.done;
  }

  function albumInfo(viewer, album, isAlbum = false) {
    if (!validNumber(album?.id) || !/^-?[1-9]\d{0,14}$/.test(String(album.owner_id))) return null;
    const key = album.owner_id + '_' + album.id;
    const source = album.original?.playlist_id ? album.original : album;
    const photo = album.photo ?? album.thumb ?? album.thumbs?.[0];
    const count = number(Number(album.count));
    const unit = count % 10 === 1 && count % 100 !== 11 ? 'трек' :
      count % 10 >= 2 && count % 10 <= 4 && (count % 100 < 12 || count % 100 > 14) ? 'трека' : 'треков';
    isAlbum ||= [1,'album','official'].includes(album.type);
    const followedId = String(album.followed?.owner_id) === viewer && validNumber(album.followed?.playlist_id)
      ? album.followed.playlist_id : null;
    const owned = String(album.owner_id) === viewer;
    const subscription = album.is_following === true && followedId &&
      (!owned || String(followedId) === String(album.id));
    const editable = !isAlbum && owned && !album.original && !subscription && album.permissions?.edit !== false;
    // Unfollow a saved copy only. Never send the artist's original identity to deletePlaylist.
    const copyId = owned ? album.id : followedId;
    // On subscriptions permissions.delete applies to the publisher's original.
    const removable = validNumber(copyId) && (album.permissions?.delete !== false || !!subscription);
    return {
      viewer, id: String(source.playlist_id ?? source.id), owner: String(source.owner_id), empty: album.count === 0,
      access: bounded(source.access_key, 512), copyId,
      label: { id: key, title: trackLabel(album.title) || 'Без названия', artist: count + ' ' + unit, duration: 0,
        cover: bounded(photo?.photo_135 ?? photo?.photo_68 ?? photo?.photo_300, 2048) || null, editable, removable, album: isAlbum },
    };
  }

  async function readFollowedArtists(session) {
    const seen = new Set();
    let offset = 0;
    while (session === librarySession && sameAccount(session)) {
      try {
        const page = await audioMethod('getFollowedArtists', {offset, count:100});
        if (session !== librarySession || !sameAccount(session)) return;
        if (!Array.isArray(page.artists)) throw new Error('invalid artist list');
        const before = seen.size;
        for (const artist of page.artists) {
          const item = artistInfo(session.viewer,artist);
          if (!item) {session.partial = true; continue;}
          if (seen.has(item.artistId)) continue;
          seen.add(item.artistId);
          item.label.followed = true;
          item.label.followable = false;
          if (!artist.domain) item.label.artist = 'Вы подписаны';
          session.rows.push(item);
        }
        if (!page.has_next) return;
        if (seen.size === before) { session.partial = true; return; }
        // The VK offset counts raw results, including duplicates at page boundaries.
        offset += page.artists.length;
      } catch (error) {
        if (!session.rows.length) throw error;
        session.partial = true;
        return;
      }
    }
  }

  async function readDirectory(session) {
    const albums = new Map();
    const releases = session.kind === 'albums';
    let cursor = '';
    let expected = 0;
    for (let offset = 0; offset < 50000;) {
      const page = await audioMethod('getPlaylists', { owner_id: Number(session.viewer), ...(cursor ? {start_from: cursor} : {offset}),
        count: 100, extended: 1, filters: releases ? 'albums' : 'owned,followed' });
      if (!Array.isArray(page.items)) throw new Error('no playlists');
      if (session !== librarySession || !sameAccount(session)) return;
      const before = albums.size;
      for (const item of page.items) {
        const album = albumInfo(session.viewer, item, releases);
        if (album) {
          if (item.main_artists?.length) {
            const author = item.main_artists.map(a=>trackLabel(a.name)).filter(Boolean).join(', ');
            collectionByline(album.label,item,author,album.label.artist);
          }
          albums.set(album.label.id, album);
        }
      }
      offset += page.items.length;
      expected = number(Number(page.count));
      if (offset >= expected || before === albums.size) break;
      cursor = page.next_from || '';
    }
    // VK's count can include inaccessible records. Check the music catalog as well
    // when the directory repeats the same items on subsequent pages.
    if (!releases && albums.size < expected) {
      try {
        const catalog = await catalogSection(session.viewer, 'all', AbortSignal.timeout(12000));
        for (const list of catalog) {
          if (!validNumber(list.id) || String(list.ownerId) !== session.viewer) continue;
          const item = albumInfo(session.viewer, { id: list.id, owner_id: list.ownerId,
            title: list.title, count: list.totalCount, photo: { photo_135: list.coverUrl },
            access_key: list.accessHash, permissions: { edit: false, delete: false } });
          if (item && !albums.has(item.label.id)) albums.set(item.label.id, item);
        }
      } catch { /* The directory can still be displayed. */ }
      session.partial = albums.size < expected;
    }
    if (releases) {
      const known = new Map([...albums.values()].map(item => [item.owner + '_' + item.id, item]));
      try {
        await indexRecordings(session.viewer, (song, track) => {
          const release = song.album;
          if (!release?.title) return;
          const key = release.owner_id + '_' + release.id;
          let item = known.get(key) ?? albums.get(key);
          if (!item) {
            item = albumInfo(session.viewer, release, true);
            if (!item) return;
            item.copyId = null;
            item.label.removable = false;
            item.label.followable = item.owner !== session.viewer;
            collectionByline(item.label,song,trackLabel(song.artist),'Из моих треков');
            albums.set(key, item);
          }
          (item.mine ??= new Set()).add(track.id);
          item.label.my_tracks = true;
        });
      } catch { session.partial = true; }
    }
    if (session !== librarySession || !sameAccount(session)) return;
    directory = albums;
    session.rows = Array.from(albums.values());
  }

  function releaseParams(item) {
    return {owner_id:Number(item.owner), playlist_id:Number(item.id),
      ...(item.access ? {access_key:item.access} : {})};
  }

  function setSubscription(item, copyId) {
    item.copyId = copyId;
    item.label.removable = validNumber(copyId);
    item.label.followable = !item.label.removable && item.owner !== item.viewer;
  }

  function syncSubscription(item, copyId) {
    // The search and library views may have different IDs for one release.
    const opened = Array.from(details.values(),s=>[s.album,...(s.releases ?? [])]).flat();
    for (const other of [...directory.values(), ...(searchSession?.rows ?? []), ...opened]) {
      if (other !== item && sameAccount(other) && other.owner === item.owner && other.id === item.id &&
          other.owner !== item.viewer && !other.label.restricted) {
        setSubscription(other, copyId);
        other.checked = false;
      }
    }
  }

  async function checkSubscription(item) {
    if (!item.label.followable) return;
    const reply = await audioMethod('getPlaylistById', releaseParams(item));
    const info = reply.playlist ?? reply;
    if (!sameAccount(item) || String(info.id) !== item.id || String(info.owner_id) !== item.owner)
      throw new Error('different album');
    if (info.is_following === true || info.is_following === 1) {
      const copy = info.followed;
      if (String(copy?.owner_id) === item.viewer && validNumber(copy?.playlist_id))
        setSubscription(item, copy.playlist_id);
      else item.label.followable = false;
    }
    item.checked = true;
  }

  async function readSongs(session, source) {
    const seen = new Set();
    let offset = 0;
    do {
      if ((session !== librarySession && !currentDetail(session)) || !sameAccount(session)) return;
      let page;
      try { page = await sectionPage(source, offset); }
      catch (error) {
        if (!offset) throw error;
        session.partial = true;
        return;
      }
      const before = session.rows.length;
      appendRows(session.rows, seen, page.items);
      offset += page.items.length;
      if (!page.more && !(offset < page.total)) return;
      if (before === session.rows.length) break;
    } while (offset < 50000);
    session.partial = true;
  }

  async function library(serial, kind, key) {
    const viewer = String(window.vk?.id);
    const session = { serial, viewer, kind, state: 'loading', rows: [], partial: false };
    librarySession = session;
    if (!validNumber(viewer)) { session.state = 'login'; return; }
    try {
      if (kind === 'artists') {
        await readFollowedArtists(session);
      } else if (kind === 'lists' || kind === 'albums') {
        await readDirectory(session);
      } else if (kind === 'mine') {
        session.title = 'Мои треки';
        await readSongs(session, { viewer, owner: viewer, id: '-1', access: '' });
      } else if (kind === 'album' || kind === 'album_mine') {
        const album = directory.get(key);
        if (!sameAccount(album)) throw new Error('unknown playlist');
        session.album = album;
        session.title = album.label.title;
        if (kind === 'album_mine') {
          if (!album.mine?.size) throw new Error('no matching library tracks');
          await readSongs(session, {viewer, owner:viewer, id:'-1', access:''});
          session.rows = session.rows.filter(row => album.mine.has(row.label.id));
        } else if (!album.empty) {
          await Promise.all([readSongs(session, album),
            checkSubscription(album).catch(() => { /* Keep the track list available. */ })]);
        }
      } else if (kind === 'general' || kind === 'explore') {
        session.title = kind === 'general' ? 'Для вас' : 'Обзор';
        session.rows = await catalogSection(viewer, kind, AbortSignal.timeout(15000));
      } else throw new Error('unknown section');
      if (session === librarySession && (kind === 'album' || kind === 'general' || kind === 'explore'))
        await matchRecordings(session);
      session.state = 'ready';
    } catch { session.state = 'failed'; }
  }

  function libraryResult(serial) {
    const session = librarySession;
    if (!sameAccount(session) || session.serial !== serial) return null;
    return { state: session.state, partial: session.partial, album:session.album?.label,
      tracks: session.state === 'ready' ? session.rows.map(rowLabel) : [] };
  }

  function rowLabel(row) {
    if (!row.raw) return row.label;
    const track = audioRecord(row.raw);
    const result = {...row.label, save:saveState(track)};
    const copy = libraryCopy(track);
    if (copy && copy.id !== track.id) result.library_id = copy.id;
    return result;
  }

  function syncArtist(item) {
    const {followed,followable} = item.label;
    for (const session of details.values()) {
      if (sameAccount(session) && session.album?.artistId === item.artistId)
        Object.assign(session.album.label,{followed,followable});
    }
    const list = librarySession;
    if (!sameAccount(list) || list.kind !== 'artists' || list.state !== 'ready') return;
    const index = list.rows.findIndex(row => row.artistId === item.artistId);
    if (!followed && index >= 0) list.rows.splice(index,1);
    if (followed && index < 0) list.rows.unshift({...item,label:{...item.label}});
  }

  async function changeArtist(session,source,item,follow) {
    const fromList = source === 'library' && session.kind === 'artists' && !follow;
    const fromProfile = source === 'search_header' && session.kind === 'artist';
    const active = () => sameAccount(item) && (fromList
      ? session === librarySession && session.rows.includes(item)
      : fromProfile && currentDetail(session) && session.album === item);
    if (!active() || !validArtistId(item.artistId) || item.label.id !== 'artist:' + item.artistId ||
        (follow ? !item.label.followable || item.label.followed : !item.label.followed))
      throw new Error('invalid artist action');
    // Recheck the state before retrying a request with an unknown outcome.
    if (item.uncertain) await artistProfile(item);
    if (!active()) throw new Error('stale artist');
    if (item.label.followed !== follow) {
      if (follow && !item.label.followable) throw new Error('cannot follow artist');
      item.uncertain = true;
      const method = follow ? 'followArtist' : 'unfollowArtist';
      const reply = await audioMethod(method,{artist_id:item.artistId}).catch(() => null);
      if (!sameAccount(item)) throw new Error('account changed');
      if (reply === 1 || reply === true ||
          (String(reply?.id) === item.artistId && reply?.is_followed === follow)) {
        item.label.followed = follow;
        item.label.followable = !follow;
      } else {
        const profile = await artistProfile(item);
        const state = profile.artists.find(a => String(a.id) === item.artistId)?.is_followed;
        if (state !== follow && state !== Number(follow)) throw new Error('unconfirmed artist change');
      }
    }
    if (item.label.followed !== follow || !sameAccount(item)) throw new Error('artist change failed');
    item.uncertain = false;
    syncArtist(item);
    return item.label;
  }

  let rowChange;
  async function editRow(token, source, serial, index, id, op) {
    const searching = ['search','search_header','artist_albums'].includes(source);
    const session = searching ? searchFor(serial) : librarySession;
    if (rowChange?.state === 'loading' || token === rowChange?.token) return false;
    const change = {token, viewer:session?.viewer, state:'loading'};
    rowChange = change;
    try {
      const header = source === 'album' || source === 'search_header';
      const rows = source === 'artist_albums' ? session?.releases : session?.rows;
      const item = header ? (index === 0 ? session?.album : null) : rows?.[index];
      if (!sameAccount(session) || session.serial !== serial || session.state !== 'ready' ||
          !item || item.label.id !== id) throw new Error('stale row');
      if (op === 'subscribe' || op === 'unsubscribe') {
        change.album = await changeArtist(session,source,item,op === 'subscribe');
      } else if (op === 'follow') {
        const active = () => searching
          ? session === searchFor(serial) &&
            (searchSession?.rows.includes(item) || session.releases?.includes(item) || session.album === item)
          : directory.get(id) === item && session === librarySession && item.label.album;
        if (!active() || !sameAccount(item) ||
            !item.label.followable || item.owner === item.viewer || item.copyId || !validNumber(item.id))
          throw new Error('not a collection');
        if (!item.checked) await checkSubscription(item);
        if (!sameAccount(item) || !active())
          throw new Error('stale album');
        if (item.label.followable) {
          // On an uncertain result, check the subscription again before any retry.
          item.checked = false;
          const copy = await audioMethod('followPlaylist', releaseParams(item));
          if (!sameAccount(item) || String(copy.owner_id) !== item.viewer || !validNumber(copy.playlist_id))
            throw new Error('subscription not confirmed');
          setSubscription(item, copy.playlist_id);
        }
        if (item.copyId) syncSubscription(item, item.copyId);
        change.album = item.label;
      } else if (op === 'discard') {
        if (searching || directory.get(id) !== item || !item.label.removable || !validNumber(item.copyId) ||
            !sameAccount(item)) throw new Error('no copy');
        const result = await audioMethod('deletePlaylist', {owner_id:Number(item.viewer), playlist_id:Number(item.copyId)});
        if (result !== 1 || !sameAccount(item)) throw new Error('not confirmed');
        syncSubscription(item, null);
        if (item.label.album && item.owner !== item.viewer) {
          setSubscription(item, null);
          item.checked = true;
          change.album = item.label;
        } else {
          if (directory.get(id) === item) directory.delete(id);
          item.label.removable = false;
        }
      } else {
        const track = audioRecord(item.raw);
        if (!track || track.id !== id) throw new Error('wrong track');
        const state = saveState(track);
        if (op === 'add' && ['ready','failed'].includes(state)) await saveTrack(id, track);
        else if (op === 'remove' && ['saved','remove_failed'].includes(state)) await changeLibrary(id,false,track);
        else if (op === 'restore' && ['removed','restore_failed'].includes(state)) await changeLibrary(id,true,track);
        else throw new Error('stale action');
        change.save = saveState(track);
        change.library_id = libraryCopy(track)?.id;
        if (session.album?.label.album) change.album = session.album.label;
        if (!(op === 'remove' ? ['removed','removed_readonly','ready'] : ['saved','saved_readonly']).includes(change.save))
          throw new Error('not confirmed');
      }
      change.state = 'ready';
      return true;
    } catch {
      change.state = 'failed';
      return false;
    }
  }
  function editResult(token) {
    if (!sameAccount(rowChange) || token !== rowChange.token) return null;
    const {state, save, album, library_id} = rowChange;
    return {state, save, album, library_id};
  }

  // Mutations are explicit, single-shot, and scoped to the current account and song picker.
  let mutation;
  async function savePlaylist(serial, key, title, description, ids) {
    const session = librarySession;
    if (mutation?.state === 'loading' || mutation?.session === session) return false;
    const change = { session, serial, state: 'loading' };
    mutation = change;
    try {
      if (!sameAccount(session) || session.serial !== serial || session.kind !== 'mine' ||
          session.state !== 'ready' || !Array.isArray(ids)) throw new Error('stale selection');
      const available = new Set(session.rows.map(row => row.label.id));
      const selected = [...new Set(ids)];
      if (selected.some(id => !available.has(id))) throw new Error('unknown audio');
      const owner_id = Number(session.viewer);
      const audio_ids = selected.reverse().join(',');
      let album;
      if (key) {
        album = directory.get(key);
        if (!sameAccount(album) || !album.label.editable || !audio_ids) throw new Error('not editable');
        const reply = await audioMethod('addToPlaylist', { owner_id, playlist_id: Number(album.id), audio_ids });
        if (!Array.isArray(reply) || reply.length !== selected.length || reply.some(i => !validNumber(i.audio_id)))
          throw new Error('not confirmed');
        album.empty = false;
      } else {
        title = bounded(title, 200);
        if (!title) throw new Error('no title');
        const reply = await audioMethod('createPlaylist', { owner_id, title, description: bounded(description, 200),
          ...(audio_ids ? { audio_ids } : {}) });
        album = albumInfo(session.viewer, reply);
        if (!album || album.owner !== session.viewer || !sameAccount(session)) throw new Error('not confirmed');
        directory.set(album.label.id, album);
      }
      change.album = album.label;
      change.state = 'ready';
      return true;
    } catch {
      change.state = 'failed';
      return false;
    }
  }
  function playlistResult(serial) {
    if (!mutation || mutation.serial !== serial || !sameAccount(mutation.session)) return null;
    return { state: mutation.state, tracks: mutation.album ? [mutation.album] : [] };
  }

  window.belyashPlayer = Object.freeze({ snapshot, command, queue, playQueue, saveTrack:id=>saveTrack(id), search, searchResult, openSearch,
    openTrackLink, closeDetail:serial=>details.delete(serial), editRow, editResult,
    library, libraryResult, savePlaylist, playlistResult,
    playResult: (serial, index, id) => playRows(searchFor(serial), serial, index, id),
    playLibrary: (serial, index, id) => playRows(librarySession, serial, index, id),
    removeTrack: id => changeLibrary(id, false), restoreTrack: id => changeLibrary(id, true) });
})();
