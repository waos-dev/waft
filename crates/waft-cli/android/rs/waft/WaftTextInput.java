package rs.waft;

import android.content.Context;
import android.graphics.Matrix;
import android.graphics.RectF;
import android.icu.text.BreakIterator;
import android.os.Handler;
import android.os.Looper;
import android.text.DynamicLayout;
import android.text.Editable;
import android.text.InputType;
import android.text.Layout;
import android.text.Selection;
import android.text.SpannableStringBuilder;
import android.text.TextPaint;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.util.Objects;

/**
 * Waft's text input: the view the system's keyboards edit a field's text through. A keyboard edits
 * text only through the {@link InputConnection} of a focused view, which NativeActivity's own
 * content view does not give, so {@link WaftActivity} adds this one beside it. It draws nothing and
 * takes no touches: the window's surface and its input stay NativeActivity's.
 *
 * <p>The field's text, its selection and its composing region live here, in {@link #editable}, on
 * the main thread, where the keyboard reads and edits them and must be answered at once. The app's
 * native code runs on a thread of its own: it starts a field, sets its value and stops it through
 * {@link #start}, {@link #setEditingState} and {@link #stop}, which carry each out on the main
 * thread, and hears each change the keyboard made, once its batch of edits ends, and each action
 * key, through {@link #onEditingState} and {@link #onEditorAction}. Every change to the editable
 * is made inside {@link #beginEdit} and {@link #endEdit}, which tell both sides. This is the half
 * of Flutter's Android {@code TextInputPlugin} and {@code InputConnectionAdaptor} that is Java's.
 *
 * <p>Where the field, its caret and its composing text are, only the native code knows, and tells
 * through {@link #setCursorAnchor}; a keyboard that places its candidates beside them, as one does
 * while keys are typed on a physical keyboard, asks to be told ({@link #tellCursorAnchor}).
 *
 * <p>A key the app's native code leaves unhandled reaches this view while it has the focus: while a
 * field takes text, it types into it ({@link #type}), as Flutter's {@code handleKeyEvent} does for a
 * key its framework left. A key the keyboard takes, it edits through the connection instead, and
 * neither the native code nor this view sees it.
 *
 * <p>The app's native code is one for the process, whichever activities it has: it gives each
 * field it starts the number the framework gave the field's connection ({@link #start}), and
 * everything this tells it of the field carries that number, as Flutter's {@code TextInputPlugin}
 * sends its input target's client id with each message, so that the framework drops what was meant
 * for a field it has since replaced. The number is the {@link Field}'s, and a field of another
 * connection starts only once the last one's edits are told and its text is gone ({@link
 * #endField}), so that no field's text is ever told as another's. The native methods are registered by the app's native code
 * before it starts a field. waft-cli compiles this class into every Android app.
 */
final class WaftTextInput extends View {
    private final InputMethodManager inputMethods;
    private final Handler mainThread = new Handler(Looper.getMainLooper());
    /** The field's text, its selection and its composing region; the main thread's alone. */
    private final SpannableStringBuilder editable = new SpannableStringBuilder();
    /** Sets the editable's composing region, which only a connection can. */
    private final BaseInputConnection composer;
    /** The editable's lines, for the arrow keys that move a line up or down. */
    private final Layout lines;
    /** What the keyboard is told of the field that takes text; null while none does. */
    private Field field;
    private int editDepth;
    /** The editable as the outermost edit under way found it. */
    private State editStart;
    /** The state both sides last agreed on: the last the native code set or was told. */
    private State known = State.NONE;
    /** What the keyboard edits the field through; null before it connects. */
    private Connection connection;
    /** The keyboard's request to hear the text as it changes, while it monitors it. */
    private ExtractedTextRequest extractMonitor;
    /** Where the field is, as the native code last told; null until it did. */
    private CursorAnchor cursorAnchor;
    /** Whether the keyboard asked to hear where the caret is as that changes. */
    private boolean monitorsCursor;

    WaftTextInput(Context context) {
        super(context);
        setFocusable(true);
        setFocusableInTouchMode(true);
        inputMethods = context.getSystemService(InputMethodManager.class);
        composer =
                new BaseInputConnection(this, true) {
                    @Override
                    public Editable getEditable() {
                        return editable;
                    }
                };
        lines = DynamicLayout.Builder.obtain(editable, new TextPaint(), Integer.MAX_VALUE).build();
    }

    /**
     * Has the field of connection {@code client}, configured so, take text, and shows the keyboard
     * for it; again for the field that takes text, it shows the keyboard again. Called by the app's
     * native code, from its thread.
     */
    void start(int client, int inputType, int imeOptions, String actionLabel) {
        Field started = new Field(client, inputType, imeOptions, actionLabel);
        mainThread.post(() -> startField(started));
    }

    /** No field takes text any more: the keyboard hides. Called from the native code's thread. */
    void stop() {
        mainThread.post(this::stopField);
    }

    /** The field's value as the framework set it. Called from the native code's thread. */
    void setEditingState(
            String text, int selectionStart, int selectionEnd, int composingStart, int composingEnd) {
        State state = new State(text, selectionStart, selectionEnd, composingStart, composingEnd);
        mainThread.post(() -> setState(state));
    }

    /**
     * Where the field is: {@code fieldToWindow} takes its coordinates to the window's pixels, as
     * {@link Matrix#setValues} takes it, and {@code caret} and {@code composing} are the left, top,
     * right and bottom, in the field's coordinates, of its caret and of its composing text, null
     * where it has none in sight. Called from the native code's thread.
     */
    void setCursorAnchor(float[] fieldToWindow, float[] caret, float[] composing) {
        CursorAnchor anchor =
                fieldToWindow == null ? null : new CursorAnchor(fieldToWindow, caret, composing);
        mainThread.post(
                () -> {
                    cursorAnchor = anchor;
                    if (anchor != null && monitorsCursor) {
                        tellCursorAnchor();
                    }
                });
    }

    private void startField(Field started) {
        boolean newField = !started.equals(field);
        if (field == null || field.client != started.client) {
            endField();
        }
        field = started;
        requestFocus();
        // The keyboard connects anew for each connection's field, and reads a field's
        // configuration only as it connects.
        if (newField) {
            inputMethods.restartInput(this);
        }
        if (started.inputType == InputType.TYPE_NULL) {
            hideKeyboard();
        } else {
            inputMethods.showSoftInput(this, 0);
        }
    }

    /**
     * Ends the last field's editing, as Flutter's plugin gives each client an editable of its own:
     * what its keyboard was in the middle of ends and is told as that field's, and its text goes.
     */
    private void endField() {
        if (connection != null) {
            connection.closeConnection();
            connection = null;
        }
        extractMonitor = null;
        editDepth = 0;
        editable.clear();
        Selection.removeSelection(editable);
        BaseInputConnection.removeComposingSpans(editable);
        known = State.NONE;
    }

    private void stopField() {
        field = null;
        cursorAnchor = null;
        hideKeyboard();
        inputMethods.restartInput(this);
    }

    private void hideKeyboard() {
        inputMethods.hideSoftInputFromWindow(getWindowToken(), 0);
    }

    /**
     * Takes the framework's value. Where it replaced the text or the composing region the keyboard
     * holds, the keyboard connects again, as it does to an {@code EditText} whose text is set; a
     * selection alone it is told of.
     */
    private void setState(State state) {
        State current = State.of(editable);
        boolean replaced =
                !state.text.equals(current.text)
                        || state.composingStart != current.composingStart
                        || state.composingEnd != current.composingEnd;
        known = state;
        beginEdit();
        if (!state.text.equals(current.text)) {
            editable.replace(0, editable.length(), state.text);
        }
        if (state.selectionStart >= 0 && state.selectionEnd >= 0) {
            Selection.setSelection(
                    editable, clamped(state.selectionStart), clamped(state.selectionEnd));
        } else {
            Selection.removeSelection(editable);
        }
        if (state.composingStart >= 0 && state.composingStart < state.composingEnd) {
            composer.setComposingRegion(state.composingStart, state.composingEnd);
        } else {
            BaseInputConnection.removeComposingSpans(editable);
        }
        endEdit();
        if (replaced && field != null) {
            inputMethods.restartInput(this);
        }
    }

    private int clamped(int offset) {
        return Math.max(0, Math.min(editable.length(), offset));
    }

    private void beginEdit() {
        if (editDepth++ == 0) {
            editStart = State.of(editable);
        }
    }

    /**
     * Ends an edit; the outermost tells the keyboard where the selection and the composing region
     * now are, if they changed, and the native code the value, if it is not the one both know.
     */
    private void endEdit() {
        if (editDepth == 0 || --editDepth > 0) {
            return;
        }
        State now = State.of(editable);
        if (!now.equals(editStart)) {
            tellKeyboard(now);
        }
        if (field != null && !now.equals(known)) {
            known = now;
            onEditingState(
                    field.client,
                    now.text,
                    now.selectionStart,
                    now.selectionEnd,
                    now.composingStart,
                    now.composingEnd);
        }
    }

    private void tellKeyboard(State now) {
        inputMethods.updateSelection(
                this, now.selectionStart, now.selectionEnd, now.composingStart, now.composingEnd);
        if (extractMonitor != null) {
            inputMethods.updateExtractedText(this, extractMonitor.token, extracted());
        }
        if (monitorsCursor) {
            tellCursorAnchor();
        }
    }

    /**
     * Tells the keyboard the selection, the composing text and where they are on the screen, as
     * the native code last told.
     */
    private void tellCursorAnchor() {
        if (field == null) {
            return;
        }
        CursorAnchorInfo.Builder info = new CursorAnchorInfo.Builder();
        info.setSelectionRange(
                Selection.getSelectionStart(editable), Selection.getSelectionEnd(editable));
        int composingStart = BaseInputConnection.getComposingSpanStart(editable);
        int composingEnd = BaseInputConnection.getComposingSpanEnd(editable);
        if (composingStart >= 0 && composingStart < composingEnd) {
            info.setComposingText(
                    composingStart, editable.subSequence(composingStart, composingEnd));
        }
        if (cursorAnchor != null) {
            cursorAnchor.place(info, windowOnScreen(), composingStart, composingEnd);
        }
        inputMethods.updateCursorAnchorInfo(this, info.build());
    }

    /** Where the window's left and top edges are on the screen, in pixels. */
    private int[] windowOnScreen() {
        int[] origin = new int[2];
        getRootView().getLocationOnScreen(origin);
        return origin;
    }

    private ExtractedText extracted() {
        ExtractedText extracted = new ExtractedText();
        extracted.text = editable.toString();
        extracted.partialStartOffset = -1;
        extracted.partialEndOffset = -1;
        extracted.selectionStart = Selection.getSelectionStart(editable);
        extracted.selectionEnd = Selection.getSelectionEnd(editable);
        return extracted;
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return field != null;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        // What the keyboard asked of the connection before is not asked of this one.
        monitorsCursor = false;
        if (field == null) {
            return null;
        }
        info.inputType = field.inputType;
        info.imeOptions = field.imeOptions;
        if (field.actionLabel != null) {
            info.actionLabel = field.actionLabel;
            info.actionId = field.imeOptions & EditorInfo.IME_MASK_ACTION;
        }
        info.initialSelStart = Selection.getSelectionStart(editable);
        info.initialSelEnd = Selection.getSelectionEnd(editable);
        info.setInitialSurroundingText(editable);
        connection = new Connection();
        return connection;
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        return (field != null && type(event)) || super.onKeyDown(keyCode, event);
    }

    /**
     * What a key does to the field that takes text: an arrow moves the caret, or extends the
     * selection with shift; delete and forward delete take away the selection or the character
     * beside the caret; enter in a field of one line is its action; any other key with a character
     * types it. A key reaches here only once the framework left it, as Flutter's embedding
     * redispatches a key its framework did not handle to its view.
     */
    private boolean type(KeyEvent event) {
        switch (event.getKeyCode()) {
            case KeyEvent.KEYCODE_DPAD_LEFT:
                return moveAcross(true, event.isShiftPressed());
            case KeyEvent.KEYCODE_DPAD_RIGHT:
                return moveAcross(false, event.isShiftPressed());
            case KeyEvent.KEYCODE_DPAD_UP:
                return moveLine(true, event.isShiftPressed());
            case KeyEvent.KEYCODE_DPAD_DOWN:
                return moveLine(false, event.isShiftPressed());
            case KeyEvent.KEYCODE_DEL:
                return delete(true);
            case KeyEvent.KEYCODE_FORWARD_DEL:
                return delete(false);
            case KeyEvent.KEYCODE_ENTER:
            case KeyEvent.KEYCODE_NUMPAD_ENTER:
                int action = configuredAction();
                onEditorAction(field.client, action);
                if (!insertsNewline()) {
                    return true;
                }
                return insert(event.getUnicodeChar());
            default:
                return insert(event.getUnicodeChar());
        }
    }

    private int configuredAction() {
        return field != null ? (field.imeOptions & EditorInfo.IME_MASK_ACTION) : EditorInfo.IME_ACTION_UNSPECIFIED;
    }

    /**
     * Only a multiline field configured with `TextInputAction::Newline` (mapped to
     * `IME_ACTION_NONE`) inserts `"\n"` into the native buffer; every other Return delivers its
     * configured editor action without mutating the buffer.
     */
    private boolean insertsNewline() {
        return field != null
                && (field.inputType & InputType.TYPE_TEXT_FLAG_MULTI_LINE) != 0
                && configuredAction() == EditorInfo.IME_ACTION_NONE;
    }

    private boolean moveAcross(boolean left, boolean extend) {
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        if (start < 0 || end < 0) {
            return false;
        }
        int moved = left ? characterBefore(end) : characterAfter(end);
        beginEdit();
        Selection.setSelection(editable, extend ? start : moved, moved);
        endEdit();
        return true;
    }

    private boolean moveLine(boolean up, boolean extend) {
        if (Selection.getSelectionStart(editable) < 0) {
            return false;
        }
        beginEdit();
        if (extend) {
            if (up) Selection.extendUp(editable, lines);
            else Selection.extendDown(editable, lines);
        } else {
            if (up) Selection.moveUp(editable, lines);
            else Selection.moveDown(editable, lines);
        }
        endEdit();
        return true;
    }

    private boolean delete(boolean backward) {
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        if (start < 0 || end < 0) {
            return false;
        }
        int from = Math.min(start, end);
        int to = Math.max(start, end);
        if (from == to) {
            if (backward) from = characterBefore(to);
            else to = characterAfter(from);
        }
        beginEdit();
        editable.delete(from, to);
        Selection.setSelection(editable, from);
        endEdit();
        return true;
    }

    private boolean insert(int character) {
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        // A dead key's accent combines with the next key, which this view does not compose.
        if (character == 0 || (character & KeyCharacterMap.COMBINING_ACCENT) != 0) {
            return false;
        }
        if (start < 0 || end < 0) {
            return false;
        }
        String typed = new String(Character.toChars(character));
        int from = Math.min(start, end);
        beginEdit();
        editable.replace(from, Math.max(start, end), typed);
        Selection.setSelection(editable, from + typed.length());
        endEdit();
        return true;
    }

    /** Where the character, a user-perceived one, before {@code offset} starts. */
    private int characterBefore(int offset) {
        BreakIterator characters = BreakIterator.getCharacterInstance();
        characters.setText(editable.toString());
        int before = characters.preceding(Math.min(offset, editable.length()));
        return before == BreakIterator.DONE ? 0 : before;
    }

    /** Where the character, a user-perceived one, after {@code offset} ends. */
    private int characterAfter(int offset) {
        BreakIterator characters = BreakIterator.getCharacterInstance();
        characters.setText(editable.toString());
        int after = characters.following(Math.max(offset, 0));
        return after == BreakIterator.DONE ? editable.length() : after;
    }

    /**
     * Hands the app's native code the value the keyboard changed, of the field of connection
     * {@code client}; registered by it.
     */
    private native void onEditingState(
            int client,
            String text,
            int selectionStart,
            int selectionEnd,
            int composingStart,
            int composingEnd);

    /**
     * Hands the app's native code an action key the user pressed in the field of connection
     * {@code client}; registered by it.
     */
    private native void onEditorAction(int client, int action);

    /**
     * The connection a keyboard edits the field through: the platform's own over the editable, its
     * batches of edits being this view's, so the field's value is told once a batch ends. A closed
     * one edits nothing: a keyboard may still hold it, and the editable is the next one's by then.
     */
    private final class Connection extends BaseInputConnection {
        /** The batches this connection began and has not ended. */
        private int batches;
        private boolean closed;

        Connection() {
            super(WaftTextInput.this, true);
        }

        @Override
        public Editable getEditable() {
            return closed ? null : editable;
        }

        @Override
        public boolean beginBatchEdit() {
            if (closed) {
                return false;
            }
            batches++;
            beginEdit();
            return true;
        }

        @Override
        public boolean endBatchEdit() {
            if (batches == 0) {
                return false;
            }
            batches--;
            endEdit();
            return batches > 0;
        }

        @Override
        public void closeConnection() {
            super.closeConnection();
            while (batches > 0) {
                endBatchEdit();
            }
            closed = true;
        }

        @Override
        public boolean setSelection(int start, int end) {
            beginBatchEdit();
            boolean set = super.setSelection(start, end);
            endBatchEdit();
            return set;
        }

        /**
         * Intercepts single-newline commits from soft keyboards when the field does not insert
         * newlines, routing them as the field's configured editor action instead of mutating the
         * buffer.
         */
        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            if (takesText() && !insertsNewline() && "\n".contentEquals(text)) {
                onEditorAction(field.client, configuredAction());
                return true;
            }
            return super.commitText(text, newCursorPosition);
        }

        /** An empty composition is committed, so no empty composing region is left behind. */
        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            beginBatchEdit();
            boolean set =
                    text.length() == 0
                            ? super.commitText(text, newCursorPosition)
                            : super.setComposingText(text, newCursorPosition);
            endBatchEdit();
            return set;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            if (!takesText() || Selection.getSelectionStart(editable) < 0) {
                return true;
            }
            return super.deleteSurroundingText(beforeLength, afterLength);
        }

        @Override
        public boolean performEditorAction(int action) {
            if (takesText()) {
                onEditorAction(field.client, action);
            }
            return true;
        }

        @Override
        public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
            if (closed) {
                return null;
            }
            extractMonitor = (flags & GET_EXTRACTED_TEXT_MONITOR) != 0 ? request : null;
            return extracted();
        }

        @Override
        public boolean requestCursorUpdates(int mode) {
            monitorsCursor = (mode & CURSOR_UPDATE_MONITOR) != 0;
            if ((mode & CURSOR_UPDATE_IMMEDIATE) != 0) {
                // Once this has answered: before, the system drops what is the same as it last heard.
                mainThread.post(WaftTextInput.this::tellCursorAnchor);
            }
            return true;
        }

        /**
         * From Android 13, for a keyboard that wants some of it alone: it is told all this view
         * knows, and refused where that is none of what it asks.
         */
        @Override
        public boolean requestCursorUpdates(int mode, int filter) {
            int known = CURSOR_UPDATE_FILTER_CHARACTER_BOUNDS | CURSOR_UPDATE_FILTER_INSERTION_MARKER;
            return (filter == 0 || (filter & known) != 0) && requestCursorUpdates(mode);
        }

        /** Whether a field takes text through this connection. */
        private boolean takesText() {
            return !closed && field != null;
        }
    }

    /** Where the field is in the window, and its caret and its composing text in the field. */
    private static final class CursorAnchor {
        private final Matrix fieldToWindow = new Matrix();
        private final RectF caret;
        private final RectF composing;

        CursorAnchor(float[] fieldToWindow, float[] caret, float[] composing) {
            this.fieldToWindow.setValues(fieldToWindow);
            this.caret = rect(caret);
            this.composing = rect(composing);
        }

        private static RectF rect(float[] edges) {
            return edges == null ? null : new RectF(edges[0], edges[1], edges[2], edges[3]);
        }

        /**
         * Places the caret and the text composing from {@code composingStart} to {@code
         * composingEnd}, if any does, in {@code info}, the window being at {@code windowOnScreen}.
         * The framework tells one rect for the whole of the composing text, so that is each of its
         * characters' bounds; and no baseline, so the caret's bottom is.
         */
        void place(
                CursorAnchorInfo.Builder info,
                int[] windowOnScreen,
                int composingStart,
                int composingEnd) {
            Matrix fieldToScreen = new Matrix(fieldToWindow);
            fieldToScreen.postTranslate(windowOnScreen[0], windowOnScreen[1]);
            info.setMatrix(fieldToScreen);
            int visible = CursorAnchorInfo.FLAG_HAS_VISIBLE_REGION;
            if (caret != null) {
                info.setInsertionMarkerLocation(
                        caret.left, caret.top, caret.bottom, caret.bottom, visible);
            }
            if (composing != null && composingStart >= 0) {
                for (int index = composingStart; index < composingEnd; index++) {
                    info.addCharacterBounds(
                            index,
                            composing.left,
                            composing.top,
                            composing.right,
                            composing.bottom,
                            visible);
                }
            }
        }
    }

    /**
     * A field that takes text: the number of its connection, which everything told of it carries,
     * and what the keyboard is told of it, its {@link EditorInfo}'s part the app decides.
     */
    private static final class Field {
        final int client;
        final int inputType;
        final int imeOptions;
        final String actionLabel;

        Field(int client, int inputType, int imeOptions, String actionLabel) {
            this.client = client;
            this.inputType = inputType;
            this.imeOptions = imeOptions;
            this.actionLabel = actionLabel;
        }

        @Override
        public boolean equals(Object other) {
            if (!(other instanceof Field)) {
                return false;
            }
            Field field = (Field) other;
            return client == field.client
                    && inputType == field.inputType
                    && imeOptions == field.imeOptions
                    && Objects.equals(actionLabel, field.actionLabel);
        }

        @Override
        public int hashCode() {
            return Objects.hash(client, inputType, imeOptions, actionLabel);
        }
    }

    /** A field's value: its text, selection and composing region, -1 where there is none. */
    private static final class State {
        static final State NONE = new State("", -1, -1, -1, -1);

        final String text;
        final int selectionStart;
        final int selectionEnd;
        final int composingStart;
        final int composingEnd;

        State(String text, int selectionStart, int selectionEnd, int composingStart, int composingEnd) {
            this.text = text;
            this.selectionStart = selectionStart;
            this.selectionEnd = selectionEnd;
            this.composingStart = composingStart;
            this.composingEnd = composingEnd;
        }

        static State of(SpannableStringBuilder editable) {
            return new State(
                    editable.toString(),
                    Selection.getSelectionStart(editable),
                    Selection.getSelectionEnd(editable),
                    BaseInputConnection.getComposingSpanStart(editable),
                    BaseInputConnection.getComposingSpanEnd(editable));
        }

        /** Whether the text and its composing region are {@code other}'s, wherever the selection. */
        boolean hasTextOf(State other) {
            return text.equals(other.text)
                    && composingStart == other.composingStart
                    && composingEnd == other.composingEnd;
        }

        @Override
        public boolean equals(Object other) {
            if (!(other instanceof State)) {
                return false;
            }
            State state = (State) other;
            return hasTextOf(state)
                    && selectionStart == state.selectionStart
                    && selectionEnd == state.selectionEnd;
        }

        @Override
        public int hashCode() {
            return Objects.hash(text, selectionStart, selectionEnd, composingStart, composingEnd);
        }
    }
}
