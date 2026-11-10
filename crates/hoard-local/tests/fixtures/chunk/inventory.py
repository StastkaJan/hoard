"""Inventory service used as a chunker fixture."""

import logging
from dataclasses import dataclass

log = logging.getLogger(__name__)


@dataclass
class Item:
    sku: str
    name: str
    qty: int = 0


class Inventory:
    """In-memory stock keeper; big enough to be split into its methods."""

    LOW_STOCK = 5

    def __init__(self):
        self.items = {}
        self.history = []

    def add(self, item):
        """Add a new item or merge quantities into an existing one."""
        existing = self.items.get(item.sku)
        if existing is None:
            self.items[item.sku] = item
        else:
            existing.qty += item.qty
        self.history.append(("add", item.sku, item.qty))
        log.info("added %s x%d", item.sku, item.qty)

    def remove(self, sku, qty):
        """Take `qty` units out; raises when there is not enough stock."""
        item = self.items.get(sku)
        if item is None:
            raise KeyError(sku)
        if item.qty < qty:
            raise ValueError(f"only {item.qty} of {sku} left")
        item.qty -= qty
        self.history.append(("remove", sku, qty))
        if item.qty == 0:
            del self.items[sku]
        return item

    def low_stock(self):
        """Items at or below the low-stock threshold."""
        return [i for i in self.items.values() if i.qty <= self.LOW_STOCK]

    @property
    def total(self):
        return sum(i.qty for i in self.items.values())

    @staticmethod
    def parse_line(line):
        """Parse `sku,name,qty` into an Item."""
        sku, name, qty = (part.strip() for part in line.split(","))
        return Item(sku=sku, name=name, qty=int(qty))

    def load(self, lines):
        """Load items from CSV lines, skipping blanks and comments."""
        loaded = 0
        for n, line in enumerate(lines, start=1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            try:
                self.add(self.parse_line(line))
                loaded += 1
            except ValueError:
                log.warning("bad line %d: %r", n, line)
        return loaded

    def dump(self):
        """Inverse of load."""
        rows = []
        for item in sorted(self.items.values(), key=lambda i: i.sku):
            rows.append(f"{item.sku},{item.name},{item.qty}")
        return rows

    def undo(self):
        """Revert the last history entry."""
        if not self.history:
            return None
        op, sku, qty = self.history.pop()
        if op == "add":
            self.items[sku].qty -= qty
        else:
            self.items.setdefault(sku, Item(sku, sku, 0)).qty += qty
        return op

    def report(self):
        """Human-readable stock report, low-stock items flagged."""
        low = {i.sku for i in self.low_stock()}
        lines = []
        for item in sorted(self.items.values(), key=lambda i: i.sku):
            flag = " (low)" if item.sku in low else ""
            lines.append(f"{item.sku:<8} {item.name:<20} {item.qty:>5}{flag}")
        lines.append(f"total: {self.total}")
        return "\n".join(lines)


def main():
    inv = Inventory()
    inv.add(Item("A1", "bolt", 10))
    print(inv.total)


if __name__ == "__main__":
    main()
