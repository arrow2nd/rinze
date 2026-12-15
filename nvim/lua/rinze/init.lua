local M = {}

local rpc = require('rinze.rpc')

local config = {
  -- 接続できなかったときに起動するコマンド。`--socket` は自動で足す。
  cmd = { 'rinzed' },
  socket = nil,
  startup_timeout = 30000,
  request_timeout = 10000,
  -- true なら見出しの入力中に変換候補を blink.cmp のメニューに出す
  blink = false,
  -- status() が返す、モードごとの表示
  mode_labels = {
    hiragana = 'かな',
    katakana = 'カナ',
    ['halfwidth-katakana'] = 'ｶﾅ',
    ascii = 'aA',
    ['fullwidth-latin'] = '全英',
  },
}

local ns = vim.api.nvim_create_namespace('rinze')

local EXIT_ANOTHER_RINZED_SERVES = 0
local STDERR_MAX_LINES = 4
local MAX_LEFT_CONTEXT_CHARS = 40
local MAX_ANNOTATION_WIDTH = 48

local function socket_path()
  return config.socket or require('rinze.socket').default()
end

local function append_stderr(state, data)
  if not state.active or not data then
    return
  end
  for i, chunk in ipairs(data) do
    if i == 1 and #state.lines > 0 then
      state.lines[#state.lines] = state.lines[#state.lines] .. chunk
    else
      table.insert(state.lines, chunk)
    end
  end
  while #state.lines > STDERR_MAX_LINES + 1 do
    table.remove(state.lines, 1)
  end
end

local function spawn_rinzed(path)
  if vim.fn.executable(config.cmd[1]) ~= 1 then
    error(
      'rinze: '
        .. path
        .. ' に接続できず、起動コマンド '
        .. config.cmd[1]
        .. ' も見つからない (setup の cmd で指定する)'
    )
  end
  local cmd = vim.list_extend(vim.deepcopy(config.cmd), { '--socket', path })
  local exit_code = nil
  local stderr = { active = true, lines = {} }
  local job = vim.fn.jobstart(cmd, {
    detach = true,
    on_stderr = function(_, data)
      append_stderr(stderr, data)
    end,
    on_exit = function(_, code)
      exit_code = code
    end,
  })
  if job <= 0 then
    error('rinze: 常駐プロセスを起動できない: ' .. table.concat(cmd, ' '))
  end
  local function failed_to_start()
    return exit_code ~= nil and exit_code ~= EXIT_ANOTHER_RINZED_SERVES
  end
  local chan, fatal_err = nil, nil
  vim.wait(config.startup_timeout, function()
    local c, err, fatal = rpc.connect(path)
    if fatal then
      fatal_err = err
      return true
    end
    chan = c
    return chan ~= nil or failed_to_start()
  end, 50)
  stderr.active = false
  if fatal_err then
    error(fatal_err)
  end
  if not chan then
    local reason = failed_to_start() and ('終了した: ' .. vim.trim(table.concat(stderr.lines, '\n')))
      or (config.startup_timeout .. 'ms 以内に待ち受けを始めなかった')
    error('rinze: 常駐プロセスが' .. reason)
  end
  stderr.lines = {}
  return chan
end

-- rinzed は接続ごとに入力状態を持つので、入力の場所ごとに接続を分ける
local function connect(session)
  -- 常駐プロセスが落ちて閉じた接続はつなぎ直す
  if session.chan and session.chan:is_open() then
    return session.chan
  end
  local path = socket_path()
  local chan, err, fatal = rpc.connect(path)
  if fatal then
    error(err)
  end
  session.chan = chan or spawn_rinzed(path)
  return session.chan
end

local function disconnect(session)
  session.pending = nil
  session.resume_poll = nil
  if session.chan then
    pcall(session.chan.close, session.chan)
    session.chan = nil
  end
end

local function request(session, method, ...)
  local chan = connect(session)
  local ok, res = pcall(chan.request, chan, method, { ... }, config.request_timeout)
  if not ok then
    disconnect(session)
    error(res)
  end
  return res
end

local function close_float(session)
  if session.float_win and vim.api.nvim_win_is_valid(session.float_win) then
    vim.api.nvim_win_close(session.float_win, true)
  end
  session.float_win = nil
end

local function present(v)
  return v ~= nil and v ~= vim.NIL
end

local function truncate_width(text, max_width)
  if vim.api.nvim_strwidth(text) <= max_width then
    return text
  end
  local width = 0
  local i = 1
  local len = #text
  local cut = 0
  while i <= len do
    local b = text:byte(i)
    local step = b < 0x80 and 1 or (b < 0xe0 and 2 or (b < 0xf0 and 3 or 4))
    local next_i = math.min(i + step, len + 1)
    local w = vim.api.nvim_strwidth(text:sub(i, next_i - 1))
    if width + w > max_width - 1 then
      break
    end
    width = width + w
    cut = next_i - 1
    i = next_i
  end
  return text:sub(1, cut) .. '…'
end

local function measure_widths(items, index)
  local max_width = 0
  local widths = {}
  for i, item in ipairs(items) do
    local w = vim.api.nvim_strwidth(item[index])
    widths[i] = w
    if w > max_width then
      max_width = w
    end
  end
  return widths, max_width
end

local function append_candidate_lines(lines, highlights, candidates)
  local widths, max_word_width = measure_widths(candidates.items, 2)
  for i, item in ipairs(candidates.items) do
    local prefix = item[1] .. ': ' .. item[2]
    local note = item[3]
    if present(note) and note ~= '' then
      local pad = string.rep(' ', max_word_width - widths[i] + 2)
      local shown_note = truncate_width(note, MAX_ANNOTATION_WIDTH)
      local line = prefix .. pad .. shown_note
      table.insert(lines, line)
      table.insert(highlights, { #lines - 1, #prefix + #pad, #line })
    else
      table.insert(lines, prefix)
    end
  end
  local page_line = string.format('[%d/%d]', candidates.page + 1, candidates.pages)
  table.insert(lines, page_line)
  table.insert(highlights, { #lines - 1, 0, #page_line })
end

local function append_prediction_lines(lines, highlights, predictions)
  local widths, max_word_width = measure_widths(predictions.items, 1)
  local selected = present(predictions.selected) and predictions.selected or nil
  for i, item in ipairs(predictions.items) do
    local is_selected = selected ~= nil and selected == i - 1
    local word = item[1]
    local note = item[3]
    local line = word
    local note_start = nil
    if present(note) and note ~= '' then
      local pad = string.rep(' ', max_word_width - widths[i] + 2)
      local shown_note = truncate_width(note, MAX_ANNOTATION_WIDTH)
      note_start = #word + #pad
      line = word .. pad .. shown_note
    end
    table.insert(lines, line)
    if is_selected then
      table.insert(highlights, { #lines - 1, 0, #line, 'RinzeSelected' })
    elseif note_start then
      table.insert(highlights, { #lines - 1, note_start, #line, 'RinzeAnnotation' })
    end
  end
end

local function has_float_content(minibuffer, candidates, predictions, annotation)
  return present(minibuffer)
    or present(candidates)
    or present(predictions)
    or (present(annotation) and annotation ~= '')
end

local function build_float_content(minibuffer, candidates, predictions, annotation)
  local lines = {}
  local highlights = {}
  if present(minibuffer) then
    table.insert(lines, minibuffer.prompt .. minibuffer.text .. minibuffer.preedit)
  end
  if present(candidates) then
    append_candidate_lines(lines, highlights, candidates)
  elseif present(predictions) then
    append_prediction_lines(lines, highlights, predictions)
  elseif present(annotation) and annotation ~= '' then
    local shown_note = truncate_width(annotation, MAX_ANNOTATION_WIDTH)
    table.insert(lines, shown_note)
    table.insert(highlights, { #lines - 1, 0, #shown_note })
  end
  return lines, highlights
end

local function show_float(session, minibuffer, candidates, predictions, annotation)
  if not has_float_content(minibuffer, candidates, predictions, annotation) then
    close_float(session)
    return
  end
  local lines, highlights = build_float_content(minibuffer, candidates, predictions, annotation)
  if #lines == 0 then
    close_float(session)
    return
  end
  if not (session.float_buf and vim.api.nvim_buf_is_valid(session.float_buf)) then
    session.float_buf = vim.api.nvim_create_buf(false, true)
  end
  vim.api.nvim_buf_set_lines(session.float_buf, 0, -1, false, lines)
  vim.api.nvim_buf_clear_namespace(session.float_buf, ns, 0, -1)
  for _, hl in ipairs(highlights) do
    vim.api.nvim_buf_set_extmark(session.float_buf, ns, hl[1], hl[2], {
      end_col = hl[3],
      hl_group = hl[4] or 'RinzeAnnotation',
    })
  end
  local width = 1
  for _, line in ipairs(lines) do
    width = math.max(width, vim.api.nvim_strwidth(line))
  end
  local opts = session.surface.float_config(width, #lines)
  if session.float_win and vim.api.nvim_win_is_valid(session.float_win) then
    vim.api.nvim_win_set_config(session.float_win, opts)
  else
    opts.noautocmd = true
    session.float_win = vim.api.nvim_open_win(session.float_buf, false, opts)
  end
end

local KEYS = {
  { '<Space>', 'space' },
  { '<CR>', 'enter' },
  { '<BS>', 'backspace' },
  { '<Tab>', 'tab' },
  { '<S-Tab>', 'shift-tab' },
  { '<C-g>', 'ctrl-g' },
  { '<C-q>', 'ctrl-q' },
  { '<C-j>', 'ctrl-j' },
  { '<C-k>', 'ctrl-k' },
  { '<C-t>', 'ctrl-t' },
}
for byte = 33, 126 do
  local c = string.char(byte)
  table.insert(KEYS, { ({ ['<'] = '<lt>', ['|'] = '<Bar>', ['\\'] = '<Bslash>' })[c] or c, c })
end
local KAKUTEI = 'ctrl-j'
local ESCAPE = 'escape'

local function key_list(surface_id, extra)
  local keys = {}
  for _, spec in ipairs(vim.list_extend(vim.deepcopy(KEYS), extra)) do
    local index = #keys + 1
    keys[index] = {
      lhs = spec[1],
      lhsraw = vim.keycode(spec[1]),
      name = spec[2],
      index = index,
      -- 右辺は Lua 関数でなく <Cmd> にする。blink.cmp がバッファローカルに割り当てたキーの fallback から呼ばれたとき、
      -- Lua 関数の右辺は vim.schedule で後回しにされ、続けて打ったキーと順序が入れ替わる
      rhs = string.format("<Cmd>lua require('rinze')._press('%s', %d)<CR>", surface_id, index),
    }
  end
  return keys
end

-- blink.cmp は自分のキーを挿入モードに入るときにバッファローカルに置き、fallback ではそのとき無かった
-- バッファローカルの割り当ての代わりに global な割り当てを探す。blink.cmp のキーは奪わず、rinze を global に置いて
-- fallback から rinze に回るようにする
local BLINK_DESC_PREFIX = 'blink.cmp: '
local OWN_DESC = 'rinze'

local function keymap_lookup(mode)
  local by_scope = {}
  return function(buf, key)
    local scope = buf or 'global'
    if not by_scope[scope] then
      local by_lhs = {}
      for _, map in ipairs(buf and vim.api.nvim_buf_get_keymap(buf, mode) or vim.api.nvim_get_keymap(mode)) do
        -- <C-j> などは lhsraw が修飾キーつきの形になり、lhsrawalt が 1 バイトの形になる
        by_lhs[map.lhsraw] = map
        if map.lhsrawalt then
          by_lhs[map.lhsrawalt] = map
        end
      end
      by_scope[scope] = by_lhs
    end
    return by_scope[scope][key.lhsraw]
  end
end

local function take(surface, buf, key, find, opts)
  local mode = surface.map_mode
  local scope = buf
  local original = find(buf, key)
  if original and vim.startswith(original.desc or '', BLINK_DESC_PREFIX) then
    scope = nil
    original = find(nil, key)
  end
  if scope then
    vim.api.nvim_buf_set_keymap(scope, mode, key.lhs, key.rhs, opts)
  else
    vim.api.nvim_set_keymap(mode, key.lhs, key.rhs, opts)
  end
  return { buf = scope, original = original, aside = false }
end

local function restore(mode, key, taken, find)
  if taken.buf and not vim.api.nvim_buf_is_valid(taken.buf) then
    return
  end
  local current = find(taken.buf, key)
  if not (current and current.desc == OWN_DESC) then
    return
  end
  if taken.buf then
    vim.api.nvim_buf_del_keymap(taken.buf, mode, key.lhs)
  else
    vim.api.nvim_del_keymap(mode, key.lhs)
  end
  if taken.original then
    -- mapset はバッファローカルの割り当てをカレントバッファに置く
    vim.api.nvim_buf_call(taken.buf or 0, function()
      vim.fn.mapset(taken.original)
    end)
  end
end

local function release(session, index, find)
  local held = session.held
  local taken = held.keys[index]
  held.keys[index] = nil
  if not taken.aside then
    restore(session.surface.map_mode, session.keys[index], taken, find)
  end
end

local function key_opts(surface)
  if not surface._key_opts then
    surface._key_opts = { noremap = true, nowait = true, silent = surface.silent_keys, desc = OWN_DESC }
  end
  return surface._key_opts
end

local function key_wanted(session, key)
  if key.name == 'ctrl-k' then
    return session.predicting
  end
  local delegated_to_blink = session.blink and not session.drafting and (key.name == 'tab' or key.name == 'shift-tab')
  return key.name == KAKUTEI or (not session.passthrough and not delegated_to_blink)
end

local function sync(session) -- luacheck: ignore 561
  local mode = session.surface.map_mode
  local buf = vim.api.nvim_get_current_buf()
  local active = session.enabled and session.surface.accepts_keys()
  -- 割り当ての置き直しが途中で失敗しても blink.cmp の補完を止めたまま残さないよう、割り当てより先に知らせる
  session.surface.follow_keys_taken(session, active and not session.passthrough)
  local find = nil
  local function lookup(scope, key)
    if not find then
      find = keymap_lookup(mode)
    end
    return find(scope, key)
  end
  if session.held and (session.held.buf ~= buf or not active) then
    for index in pairs(session.held.keys) do
      release(session, index, lookup)
    end
    session.held = nil
  end
  if active then
    session.held = session.held or { buf = buf, keys = {} }
    local held = session.held
    local opts = key_opts(session.surface)
    for _, key in ipairs(session.keys) do
      local wanted = key_wanted(session, key)
      if wanted and not held.keys[key.index] then
        held.keys[key.index] = take(session.surface, buf, key, lookup, opts)
      elseif not wanted and held.keys[key.index] then
        release(session, key.index, lookup)
      end
    end
  end
end

local function follow_mode(session, res)
  if res.passthrough ~= session.passthrough then
    session.passthrough = res.passthrough
    sync(session)
  end
  if res.mode ~= session.mode then
    session.mode = res.mode
    vim.cmd.redrawstatus()
  end
end

local function poll_translation(session, res, render)
  session.pending = res.translating and res or nil
  session.resume_poll = nil
  if not res.translating then
    return
  end
  local chan = session.chan
  local function poll()
    if session.pending ~= res or session.chan ~= chan or not session.enabled then
      return
    end
    if not session.surface.accepts_keys() then
      -- i_CTRL-O で一時的に抜けた場合だけ、復帰後に同じ応答の確認を続ける。
      session.resume_poll = poll
      return
    end
    local ok, next_res = pcall(request, session, 'key', 'translation-poll', '')
    if ok and session.pending == res and session.chan == chan then
      render(session, next_res)
    end
  end
  vim.defer_fn(poll, 80)
end

local function show(session, res, left_after_commit)
  session.preedit = res.preedit
  session.surface.show_preedit(session, res.preedit)
  local predictions = (not session.blink or res.drafting) and res.predictions or nil
  if session.predicting ~= present(predictions) or session.drafting ~= res.drafting then
    session.drafting = res.drafting
    session.predicting = present(predictions)
    sync(session)
  end
  show_float(session, res.minibuffer, res.candidates, predictions, res.annotation)
  session.surface.redraw()
  follow_mode(session, res)
  if session.blink then
    if res.drafting then
      res.reading = nil
    end
    session.blink.update(res, left_after_commit)
  end
  poll_translation(session, res, show)
end

local function pass_through(session, key, commit)
  local mode = session.surface.map_mode
  local taken = session.held and session.held.keys[key.index]
  local find = nil
  local function lookup(scope, k)
    if not find then
      find = keymap_lookup(mode)
    end
    return find(scope, k)
  end
  local original = taken and not taken.aside and (taken.original or (taken.buf and lookup(nil, key)))
  if original then
    taken.aside = true
    restore(mode, key, taken, lookup)
    vim.api.nvim_feedkeys(
      vim.keycode(string.format("<Cmd>lua require('rinze')._resume('%s', %d)<CR>", session.surface_id, key.index)),
      'ni',
      false
    )
    vim.api.nvim_feedkeys(key.lhsraw, 'mi', false)
  else
    vim.api.nvim_feedkeys(key.lhsraw, 'ni', false)
  end
  session.surface.insert(session, commit)
end

local function flush_in_place(session)
  if not session.chan then
    return
  end
  local ok, res = pcall(request, session, 'flush')
  if not ok then
    return
  end
  session.surface.insert_flushed(session, res.commit)
  show(session, res)
end

local function flush_to_ascii(session)
  if not session.chan or (session.preedit == '' and session.mode == 'ascii') then
    return
  end
  local ok, res = pcall(request, session, 'flush', 'ascii')
  if not ok then
    return
  end
  session.surface.insert_flushed(session, res.commit)
  show(session, res)
end

local function flush_if_cursor_left_preedit(session)
  if session.surface.cursor_left_preedit(session) then
    flush_in_place(session)
  end
end

-- 挿入モード。未確定文字列は extmark の inline の仮想テキストで出し、確定文字列は打鍵として入れる
local insert = { map_mode = 'i', silent_keys = true }

function insert.accepts_keys()
  return vim.api.nvim_get_mode().mode:match('^[iR]') ~= nil
end

function insert.left_context()
  local col = vim.api.nvim_win_get_cursor(0)[2]
  if col == 0 then
    return ''
  end
  local line = vim.api.nvim_get_current_line()
  local i = math.min(col, #line)
  local chars = 0
  while i >= 1 do
    local b = line:byte(i)
    if b < 0x80 or b >= 0xc0 then
      chars = chars + 1
      if chars == MAX_LEFT_CONTEXT_CHARS then
        return line:sub(i, col)
      end
    end
    i = i - 1
  end
  return line:sub(1, col)
end

local function in_range(b, lo, hi)
  return b ~= nil and b >= lo and b <= hi
end

local function utf8_3_len(b1, b2, b3)
  local lo = b1 == 0xe0 and 0xa0 or 0x80
  local hi = b1 == 0xed and 0x9f or 0xbf
  return in_range(b2, lo, hi) and in_range(b3, 0x80, 0xbf) and 3 or 0
end

local function utf8_4_len(b1, b2, b3, b4)
  local lo = b1 == 0xf0 and 0x90 or 0x80
  local hi = b1 == 0xf4 and 0x8f or 0xbf
  return in_range(b2, lo, hi) and in_range(b3, 0x80, 0xbf) and in_range(b4, 0x80, 0xbf) and 4 or 0
end

local function utf8_len(text, i)
  local b1, b2, b3, b4 = text:byte(i, i + 3)
  if in_range(b1, 0x01, 0x7f) then
    return 1
  elseif in_range(b1, 0xc2, 0xdf) then
    return in_range(b2, 0x80, 0xbf) and 2 or 0
  elseif in_range(b1, 0xe0, 0xef) then
    return utf8_3_len(b1, b2, b3)
  elseif in_range(b1, 0xf0, 0xf4) then
    return utf8_4_len(b1, b2, b3, b4)
  end
  return 0
end

-- 不正な UTF-8 バイト列 (生の 0x80 K_SPECIAL など) と NUL バイトを除く
local function sanitize_utf8(text)
  local n = #text
  local i = 1
  local seg_start = 1
  local out = nil
  while i <= n do
    local len = utf8_len(text, i)
    if len > 0 then
      i = i + len
    else
      if not out then
        out = {}
      end
      if i > seg_start then
        out[#out + 1] = text:sub(seg_start, i - 1)
      end
      i = i + 1
      seg_start = i
    end
  end
  if not out then
    return text
  end
  if seg_start <= n then
    out[#out + 1] = text:sub(seg_start, n)
  end
  return table.concat(out)
end

-- 確定文字列は打鍵として先読みに入れる。API で書き込むと `.` で繰り返せず、undo も打鍵と別の単位になる。
-- 'i' で先読み中のキーより前に差し込むので、後に入れるものから先に送る
function insert.insert(_, commit)
  if commit == '' then
    return
  end
  local safe = sanitize_utf8(commit)
  if safe ~= '' then
    -- 制御文字は CTRL-V を前に置き、打鍵として働かせず文字として入れる
    local literal = safe:gsub('%c', function(c)
      return '\22' .. c
    end)
    vim.api.nvim_feedkeys(literal, 'ni', true)
  end
end

local function preedit_position(session)
  local anchor = session.anchor
  if not (anchor and vim.api.nvim_buf_is_valid(anchor.buf)) then
    return nil
  end
  local pos = vim.api.nvim_buf_get_extmark_by_id(anchor.buf, ns, anchor.mark, {})
  if #pos == 0 then
    return nil
  end
  return anchor.buf, pos[1], pos[2]
end

function insert.insert_flushed(session, commit)
  local buf, row, col = preedit_position(session)
  if commit ~= '' and buf then
    local lines = vim.split(commit:gsub('\r\n', '\n'), '\n', { plain = true })
    vim.api.nvim_buf_set_text(buf, row, col, row, col, lines)
    local cursor = vim.api.nvim_win_get_cursor(0)
    if buf == vim.api.nvim_get_current_buf() and cursor[1] == row + 1 and cursor[2] >= col then
      if #lines == 1 then
        vim.api.nvim_win_set_cursor(0, { cursor[1], cursor[2] + #lines[1] })
      else
        vim.api.nvim_win_set_cursor(0, { cursor[1] + #lines - 1, #lines[#lines] + (cursor[2] - col) })
      end
    end
  end
end

function insert.cursor_left_preedit(session)
  local buf, row, col = preedit_position(session)
  if not buf then
    return false
  end
  local cursor = vim.api.nvim_win_get_cursor(0)
  return buf ~= vim.api.nvim_get_current_buf() or cursor[1] ~= row + 1 or cursor[2] ~= col
end

function insert.show_preedit(session, preedit)
  if preedit == '' then
    if session.anchor and vim.api.nvim_buf_is_valid(session.anchor.buf) then
      vim.api.nvim_buf_clear_namespace(session.anchor.buf, ns, 0, -1)
    end
    session.anchor = nil
    return
  end
  local buf = vim.api.nvim_get_current_buf()
  local mark_id = nil
  if session.anchor then
    if session.anchor.buf == buf then
      mark_id = session.anchor.mark
    elseif vim.api.nvim_buf_is_valid(session.anchor.buf) then
      vim.api.nvim_buf_clear_namespace(session.anchor.buf, ns, 0, -1)
    end
  end
  local row, col = unpack(vim.api.nvim_win_get_cursor(0))
  -- 右 gravity の印は、このあと先読みから入る確定文字列に押されて、その後ろへ動く。
  -- Neovim は同じ位置の overlay の仮想テキストを、priority が低い (同じなら先に置かれた) inline の仮想テキストの
  -- 後ろに描き、それ以外の inline の仮想テキストには上から重ねる。llama.vim などがカーソルの位置に先に置いた
  -- overlay に隠されないよう、priority を最低にする
  local mark = vim.api.nvim_buf_set_extmark(buf, ns, row - 1, col, {
    id = mark_id,
    virt_text = { { preedit, 'RinzePreedit' } },
    virt_text_pos = 'inline',
    right_gravity = true,
    priority = 0,
  })
  session.anchor = { buf = buf, mark = mark }
end

function insert.redraw() end

function insert.follow_keys_taken() end

function insert.float_config(width, height)
  return {
    relative = 'cursor',
    row = 1,
    col = 0,
    width = width,
    height = height,
    style = 'minimal',
    focusable = false,
  }
end

local function new_session(surface_id, surface, extra_keys)
  return {
    surface_id = surface_id,
    surface = surface,
    keys = key_list(surface_id, extra_keys),
    chan = nil,
    enabled = false,
    preedit = '',
    mode = nil,
    passthrough = false,
    held = nil,
  }
end

local sessions = {
  -- Esc は挿入モードでは入力途中を確定してから抜け、コマンドラインでは割り当てずに Neovim が抜ける (入力途中は捨てる)
  i = new_session('i', insert, { { '<Esc>', ESCAPE } }),
  c = new_session('c', require('rinze.cmdline'), {}),
}

local function commit_or_hold(session, commit)
  if session.held_commit then
    session.held_commit = session.held_commit .. commit
  else
    session.surface.insert(session, commit)
  end
end

local function choose(version, word, translate)
  local session = sessions.i
  local left = session.surface.left_context()
  local ok, res = pcall(request, session, translate and 'translate-choice' or 'choose', version, word, left)
  if not ok then
    vim.notify(tostring(res), vim.log.levels.ERROR)
    return
  end
  commit_or_hold(session, res.commit)
  show(session, res, left .. res.commit)
end

local function settle_menu(session, name)
  if not session.blink then
    return '', false
  end
  -- settle の vim.wait(0) は、blink.cmp が後回しにしたほかのキーの処理も走らせ、その中でもここを通る
  local outer = session.held_commit
  session.held_commit = ''
  local ok, consumed = pcall(session.blink.settle, name)
  local held = session.held_commit
  session.held_commit = outer
  if not ok then
    vim.notify(tostring(consumed), vim.log.levels.ERROR)
    consumed = false
  end
  return held, consumed
end

local function on_key(session, key)
  local held, consumed = settle_menu(session, key.name)
  if consumed then
    session.surface.insert(session, held)
    return
  end
  -- CursorMovedI は先読みが尽きるまで起きないので、続けて打たれたキーの前でも確かめる
  flush_if_cursor_left_preedit(session)
  local left = session.surface.left_context() .. held
  local name = key.name
  if session.predicting then
    name = ({ ['ctrl-j'] = 'tab', ['ctrl-k'] = 'shift-tab' })[name] or name
  elseif name == 'ctrl-k' then
    pass_through(session, key, held)
    return
  end
  local ok, res = pcall(request, session, 'key', name, left)
  if not ok then
    vim.notify(tostring(res), vim.log.levels.ERROR)
    pass_through(session, key, held)
    return
  end
  if res.handled then
    session.surface.insert(session, held .. res.commit)
  else
    pass_through(session, key, held .. res.commit)
  end
  show(session, res, left .. res.commit)
end

local function on_escape(session, key)
  local held = settle_menu(session, ESCAPE)
  local ok, res = pcall(request, session, 'flush')
  pass_through(session, key, held .. (ok and res.commit or ''))
  if ok then
    show(session, res)
  end
end

function M._press(surface_id, index)
  local session = sessions[surface_id]
  local key = session.keys[index]
  local taken = session.held and session.held.keys[index]
  -- blink.cmp の fallback は、挿入モードに入ったときにあった rinze の割り当てを覚えていて、rinze が手を離したあとも呼ぶ
  if not taken or taken.aside then
    vim.api.nvim_feedkeys(key.lhsraw, 'ni', false)
  elseif key.name == ESCAPE then
    on_escape(session, key)
  else
    on_key(session, key)
  end
end

local function retake_key(session, buf, index)
  local key = session.keys[index]
  if key and key_wanted(session, key) and not session.held.keys[index] then
    local find = keymap_lookup(session.surface.map_mode)
    session.held.keys[index] = take(session.surface, buf, key, find, key_opts(session.surface))
  end
end

function M._resume(surface_id, index)
  local session = sessions[surface_id]
  local taken = session.held and session.held.keys[index]
  if taken and taken.aside then
    session.held.keys[index] = nil
  end
  local buf = vim.api.nvim_get_current_buf()
  if session.enabled and session.surface.accepts_keys() and session.held and session.held.buf == buf then
    retake_key(session, buf, index)
    return
  end
  sync(session)
end

function M.setup(opts)
  config = vim.tbl_extend('force', config, opts or {})
  vim.api.nvim_set_hl(0, 'RinzePreedit', { default = true, link = 'Underlined' })
  vim.api.nvim_set_hl(0, 'RinzeAnnotation', { default = true, link = 'Comment' })
  vim.api.nvim_set_hl(0, 'RinzeSelected', { default = true, link = 'PmenuSel' })
end

function insert.attach(session)
  if config.blink then
    session.blink = require('rinze.blink')
    session.blink.attach(socket_path(), { choose = choose })
  end
  local group = vim.api.nvim_create_augroup('rinze', { clear = true })
  local function sync_insert()
    sync(session)
    if session.resume_poll and insert.accepts_keys() then
      vim.schedule(session.resume_poll)
      session.resume_poll = nil
    end
  end
  -- ModeChanged は InsertEnter のあとに起きるので、InsertEnter で割り当てを置くプラグインより後に置ける。
  -- 同じ文字で始まる長い割り当てより後に置いた <nowait> だけが、続きを待たずに働く
  vim.api.nvim_create_autocmd({ 'ModeChanged', 'BufEnter' }, {
    group = group,
    callback = sync_insert,
  })
  local function leave_to_ascii()
    flush_to_ascii(session)
  end
  -- InsertLeave は i_CTRL-O でも起きる。CTRL-O のあとは挿入モードに戻るので見出しとモードを残し、
  -- 戻ったときにカーソルが動いていれば CursorMovedI で確定する
  vim.api.nvim_create_autocmd('InsertLeave', {
    group = group,
    callback = function()
      if not vim.api.nvim_get_mode().mode:match('^ni') then
        leave_to_ascii()
      end
    end,
  })
  -- 挿入モードのまま別のウィンドウやバッファへ移ったとき、またはフォーカスを失ったときは InsertLeave が起きない
  vim.api.nvim_create_autocmd({ 'WinLeave', 'BufLeave', 'FocusLost' }, {
    group = group,
    callback = leave_to_ascii,
  })
  vim.api.nvim_create_autocmd('CursorMovedI', {
    group = group,
    callback = function()
      flush_if_cursor_left_preedit(session)
    end,
  })
end

function insert.detach(session)
  vim.api.nvim_del_augroup_by_name('rinze')
  if session.blink then
    session.blink.detach()
    session.blink = nil
  end
end

local function enable(session, hooks)
  if session.enabled then
    return
  end
  local res = request(session, 'reset')
  session.surface.attach(session, hooks)
  session.enabled = true
  follow_mode(session, res)
  sync(session)
end

local function disable(session)
  if not session.enabled then
    return
  end
  flush_in_place(session)
  disconnect(session)
  session.enabled = false
  sync(session)
  session.surface.detach(session)
  close_float(session)
  session.preedit = ''
  session.mode = nil
  vim.cmd.redrawstatus()
end

local cmdline_hooks = {
  leave = function()
    local session = sessions.c
    disconnect(session)
    disable(session)
  end,
  focus_lost = function()
    flush_to_ascii(sessions.c)
  end,
  moved = function()
    flush_if_cursor_left_preedit(sessions.c)
  end,
}

local function in_cmdline()
  return vim.api.nvim_get_mode().mode == 'c'
end

-- コマンドラインでは、そのコマンドラインの間だけ有効にする。挿入モードの状態とは別の接続で、別の入力状態を持つ
function M.enable()
  if in_cmdline() then
    enable(sessions.c, cmdline_hooks)
  else
    enable(sessions.i)
  end
end

function M.disable()
  disable(in_cmdline() and sessions.c or sessions.i)
end

function M.toggle()
  local session = in_cmdline() and sessions.c or sessions.i
  if session.enabled then
    M.disable()
  else
    M.enable()
  end
end

-- コマンドラインで有効な間はコマンドラインの状態を、それ以外は挿入モードの状態を返す
local function current()
  if in_cmdline() and sessions.c.enabled then
    return sessions.c
  end
  return sessions.i
end

function M.preedit()
  return current().preedit
end

-- 有効な間は `hiragana` `katakana` `halfwidth-katakana` `ascii` `fullwidth-latin` のどれか、無効なら nil
function M.mode()
  return current().mode
end

-- ステータスラインに出す文字列。無効なら空
function M.status()
  local mode = current().mode
  return mode and config.mode_labels[mode] or ''
end

return M
