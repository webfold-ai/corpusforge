import unittest
from collections import Counter
from collect_overture import convert
class TestOverture(unittest.TestCase):
    def row(self):
        return dict(bbox={'xmin':147.3,'ymin':-42.8},addresses=[{'country':'AU','region':'AU-TAS','locality':'Hobart'}],operating_status='open',basic_category='restaurant',websites=['https://example.com.au/a?b=2','https://facebook.com/example'],sources=[{'dataset':'meta','license':'CDLA-Permissive-2.0','property':''}],id='test-place',confidence=.8)
    def test_permitted(self):
        x=convert(self.row(),Counter())
        self.assertEqual(len(x),1);self.assertEqual(x[0]['host'],'example.com.au');self.assertEqual(x[0]['locality'],'Hobart')
        self.assertNotIn('bbox',x[0]);self.assertNotIn('addresses',x[0]);self.assertNotIn('websites',x[0])
    def test_excluded(self):
        for field,value in [('addresses',[{'country':'AU','region':'AU-VIC','locality':'Hobart'}]),('bbox',{'xmin':145.1,'ymin':-37.8}),('sources',[{'dataset':'x','license':'ODbL-1.0'}]),('operating_status','permanently_closed'),('basic_category','residential')]:
            r=self.row();r[field]=value;self.assertEqual(convert(r,Counter()),[],field)
if __name__=='__main__':unittest.main()
