// ============ File: tf-tree-grid.js - Project a filtered set of rows into the dashboard tree with multiple columns. ============
(() => {
  class TfTreeGrid extends customElements.get('tf-tree') {
    connectedCallback() {
      super.connectedCallback();
      this._container.setAttribute('role', 'treegrid');
      this._container.setAttribute('aria-label', this.getAttribute('aria-label'));
      this._rootList.setAttribute('role', 'rowgroup');
    }

    // The caller has already selected the visible ancestors, children and separators.
    showRows(rows, selectedId) {
      this._selectedId = selectedId;
      this.nodes = rows;
      this._flatVisible = this._flatVisible.filter((row) => !row.disabled);
      this._setTabStop(this._tabStopId(null));
    }

    _syncRow(li, node) {
      li.setAttribute('role', 'presentation');
      li.removeAttribute('aria-selected');
      li.classList.remove('tf-tree__node--selected');
      const old = this._rowState.get(li);
      if (node.html !== old?.html) li.innerHTML = node.html;
      const row = li.firstElementChild;
      if (!node.disabled) {
        const selected = this._selectedId === node.id;
        row.classList.add('tf-tree__row');
        row.dataset.id = node.id;
        row.setAttribute('role', 'row');
        row.setAttribute('aria-level', node.depth + 1);
        row.setAttribute('aria-selected', selected);
        row.toggleAttribute('data-sel', selected);
        if (row !== this._tabStop) row.tabIndex = -1;
        if (node.hasChildren) row.setAttribute('aria-expanded', node.expanded);
        else row.removeAttribute('aria-expanded');
        for (const cell of row.children) cell.setAttribute('role', 'gridcell');
      }
      this._rowState.set(li, node);
      return node;
    }

    _focusNode(id) {
      super._focusNode(id);
      this._emit('navigate', { id });
    }
  }

  customElements.define('tf-tree-grid', TfTreeGrid);
})();
